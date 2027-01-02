//! Publish native and WebAssembly binaries last and the C ABI as a set. External compilers only see private files.
//! Withdraw the old receipt and link inputs before changing the header, then
//! install the new link inputs and commit the receipt last. A reader spanning
//! multiple builds must verify its own copies against one receipt.
mod binary;
pub(crate) mod build_graph;
mod previous;
pub(crate) mod provenance;
mod rust_wrapper;

use crate::commands::json_escape;
pub(crate) use rust_wrapper::marker as rust_wrapper_marker;
use rust_wrapper::Wrapper;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Apple ar silently discards COFF and ELF members. Keep its native Mach-O
/// handling for Apple slices and use LLVM for foreign objects and Windows.
pub(crate) fn archiver(triple: &str) -> &'static str {
    let (_, os, _) = slime_llvm::targets::canonical_arch_os_env(triple);
    let apple_slice = cfg!(target_os = "macos") && matches!(os, "darwin" | "ios");
    if cfg!(windows) || (!apple_slice && slime_llvm::driver::is_cross_triple(triple)) {
        "llvm-ar"
    } else {
        "ar"
    }
}

/// Do not let the archive index or its members inherit the build clock,
/// uid or gid. Apple ar rejects the GNU D modifier, and older releases still
/// write the caller's uid/gid under ZERO_AR_DATE, so normalize `ar rcs` output.
pub(crate) fn archive(
    output: &Path,
    object: &Path,
    math: &[PathBuf],
    tool: &str,
) -> io::Result<std::process::Output> {
    let mode = if tool == "llvm-ar" || cfg!(target_os = "linux") {
        "rcsD"
    } else {
        "rcs"
    };
    let res = slime_llvm::compiler::command(tool).map_err(io::Error::other)?
        .envs(slime_llvm::targets::sanitize_env_for_repro())
        .arg(mode)
        .arg(output)
        .arg(object)
        .args(math)
        .output()?;
    if res.status.success() && mode == "rcs" {
        let mut data = fs::read(output)?;
        if normalize_archive_metadata(&mut data)? {
            fs::write(output, &data)?;
        }
    }
    Ok(res)
}

fn normalize_archive_metadata(data: &mut [u8]) -> io::Result<bool> {
    const MAGIC: &[u8] = b"!<arch>\n";
    const HEADER_LEN: usize = 60;
    const FIELDS: [(usize, &[u8]); 3] = [
        (16, b"0           "), // mtime (12 bytes)
        (28, b"0     "),       // uid (6 bytes)
        (34, b"0     "),       // gid (6 bytes)
    ];
    if !data.starts_with(MAGIC) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "expected standard Unix archive header",
        ));
    }
    let mut pos = MAGIC.len();
    let mut changed = false;
    while pos < data.len() {
        let header_end = pos.checked_add(HEADER_LEN).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "archive header offset overflow")
        })?;
        let header = data.get(pos..header_end).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "truncated archive member header")
        })?;
        if &header[58..60] != b"`\n" {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid archive member header terminator",
            ));
        }
        let size_str = std::str::from_utf8(&header[48..58]).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, "non-UTF-8 archive member size")
        })?;
        let size = size_str.trim().parse::<usize>().map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, "invalid archive member size")
        })?;
        let next_pos = header_end
            .checked_add(size)
            .and_then(|end| end.checked_add(size & 1))
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "archive member size overflow")
            })?;
        if next_pos > data.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "truncated archive member payload",
            ));
        }
        let header = &mut data[pos..header_end];
        for (start, zeroed) in FIELDS {
            let field = &mut header[start..start + zeroed.len()];
            if field.iter().any(|&b| b != b' ') && field != zeroed {
                field.copy_from_slice(zeroed);
                changed = true;
            }
        }
        pos = next_pos;
    }
    Ok(changed)
}

const OWNER: &[u8] = b"slime native staging v1";

// Older compilers recognize only OWNER and must never reclaim a live
// parallel build while holding the shared publication lock.
const PARALLEL_OWNER: &[u8] = b"slime parallel staging v1";

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Product {
    Library,
    Executable,
    Wasm,
}

pub(crate) struct BuildOutput {
    root: PathBuf,
    stage: PathBuf,
    files: PathBuf,
    writer: File,
    #[cfg(unix)]
    product: Product,
    _lease: Option<File>,
}

fn regular(path: &Path) -> io::Result<bool> {
    match path.symlink_metadata() {
        Ok(m) if m.is_file() => Ok(true),
        Ok(_) => Err(io::Error::other(format!(
            "expected regular file at {}",
            path.display()
        ))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn directory(path: &Path) -> io::Result<bool> {
    match path.symlink_metadata() {
        Ok(m) if m.is_dir() => Ok(true),
        Ok(_) => Err(io::Error::other(format!("expected directory at {}", path.display()))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn library_file(root: &Path, name: &str) -> io::Result<bool> {
    if name == rust_wrapper::SOURCE && !directory(&root.join("src"))? {
        return Ok(false);
    }
    regular(&root.join(name))
}

// A body-only edit must not invalidate downstream C objects or Cargo's
// compiled build script. Compare bytes under the publication lock. Neither
// timestamps nor matching lengths alone establish identity.
fn same_contents(source: &Path, destination: &Path) -> io::Result<bool> {
    use std::io::Read;
    let mut staged = File::open(source)?;
    let mut installed = File::open(destination)?;
    if staged.metadata()?.len() != installed.metadata()?.len() {
        return Ok(false);
    }
    let mut left = [0; 8192];
    let mut right = [0; 8192];
    loop {
        let n = staged.read(&mut left)?;
        if n == 0 {
            return Ok(installed.read(&mut right[..1])? == 0);
        }
        installed.read_exact(&mut right[..n])?;
        if left[..n] != right[..n] {
            return Ok(false);
        }
    }
}

// macOS emits a dSYM directory. Refresh its generated files individually
// when it already exists, preserving any unrelated files in the bundle.
fn plan_sidecar(
    source: &Path,
    target: &Path,
    files: &mut Vec<(PathBuf, PathBuf)>,
) -> io::Result<()> {
    if source.symlink_metadata()?.is_dir() {
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            plan_sidecar(&entry.path(), &target.join(entry.file_name()), files)?;
        }
        return Ok(());
    } else {
        regular(source)?;
    }
    files.push((source.to_owned(), target.to_owned()));
    Ok(())
}

fn reclaim(path: &Path) -> io::Result<()> {
    let owner = path.join(".owner");
    let Ok(meta) = owner.symlink_metadata() else {
        return Ok(());
    };
    if !meta.is_file() || ![OWNER.len(), PARALLEL_OWNER.len()].contains(&(meta.len() as usize)) {
        return Ok(());
    }
    let Ok(marker) = fs::read(&owner) else {
        return Ok(());
    };
    if marker == PARALLEL_OWNER {
        // The owning compiler takes this lock before writing the marker.
        // A failed or completed job can disappear during this scan.
        let Ok(lease) = File::options().read(true).write(true).open(owner) else {
            return Ok(());
        };
        if lease.try_lock().is_err() {
            return Ok(());
        }
    } else if marker != OWNER {
        return Ok(());
    }
    fs::remove_dir_all(path)
}

fn begin_publication(
    writer: &File,
    root: &Path,
    work: &Path,
    current: Option<&Path>,
) -> io::Result<()> {
    writer.lock()?;
    binary::recover(root, work)?;
    recover(root, work)?;
    for entry in fs::read_dir(work)? {
        let entry = entry?;
        if current != Some(entry.path().as_path())
            && entry.file_name().to_string_lossy().starts_with("build-")
            && entry.path().symlink_metadata().is_ok_and(|m| m.is_dir())
        {
            reclaim(&entry.path())?;
        }
    }
    Ok(())
}

impl BuildOutput {
    pub(crate) fn new(root: &Path, product: Product) -> io::Result<Self> {
        let work = root.join(".slime-native");
        match fs::create_dir(&work) {
            Ok(()) => (),
            Err(e)
                if e.kind() == io::ErrorKind::AlreadyExists
                    && work.symlink_metadata()?.is_dir() => {}
            Err(e) => return Err(e),
        }
        let lock_path = work.join("writer.lock");
        regular(&lock_path)?;
        let lock = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(lock_path)?;
        // Library reuse reads public files before codegen. Other targets
        // can compile entirely in private and lock only at publication.
        if product == Product::Library {
            begin_publication(&lock, root, &work, None)?;
        }
        // A killed driver's clang/ar child can outlive its lock. Never reuse
        // that child's working directory, even if the OS reuses the PID.
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_nanos();
        let stage = work.join(format!("build-{}-{nonce}", std::process::id()));
        fs::create_dir(&stage)?;
        let marker = stage.join(".owner");
        let (files, lease) = if product == Product::Library {
            fs::write(marker, OWNER)?;
            (stage.clone(), None)
        } else {
            let mut lease = File::create_new(marker)?;
            lease.lock()?;
            lease.write_all(PARALLEL_OWNER)?;
            // A standalone source can itself be named .owner.slime.
            let files = stage.join("files");
            fs::create_dir(&files)?;
            (files, Some(lease))
        };
        Ok(Self {
            root: root.to_owned(),
            stage,
            files,
            writer: lock,
            #[cfg(unix)]
            product,
            _lease: lease,
        })
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn path(&self) -> &Path {
        &self.files
    }

    pub(crate) fn public_path(&self, path: &Path) -> io::Result<PathBuf> {
        if path.parent() != Some(self.path()) {
            return Err(io::Error::other("unexpected staged output path"));
        }
        Ok(self.root.join(
            path.file_name()
                .ok_or_else(|| io::Error::other("missing output filename"))?,
        ))
    }

    fn library_name<'a>(&self, path: &'a Path) -> io::Result<&'a str> {
        if path == self.path().join(rust_wrapper::SOURCE) {
            return Ok(rust_wrapper::SOURCE);
        }
        if path.parent() != Some(self.path()) {
            return Err(io::Error::other("unexpected staged library output path"));
        }
        path.file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| io::Error::other("missing output filename"))
    }

    pub(crate) fn check_library_destination(&self, stem: &str, artifacts: &[String]) -> io::Result<()> {
        let names = artifacts
            .iter()
            .map(|path| self.library_name(Path::new(path)).map(str::to_owned))
            .collect::<io::Result<Vec<_>>>()?;
        Wrapper::for_names(stem, &names)?.check_destination(&self.root, stem)
    }

    /// Linkers and symbol tools can outlive a killed compiler. Only the
    /// lock holder can replace the public executable, in one final rename.
    pub(crate) fn publish_binary(
        &self,
        binary: &Path,
        artifacts: &mut [String],
        lock: Option<&(PathBuf, slime_pkg::Lockfile)>,
    ) -> io::Result<()> {
        begin_publication(
            &self.writer,
            &self.root,
            self.stage.parent().expect("stage directory"),
            Some(&self.stage),
        )?;
        let dest = self.public_path(binary)?;
        regular(&dest)?;
        let meta = binary.symlink_metadata()?;
        if !meta.is_file() || meta.len() == 0 {
            return Err(io::Error::other("missing or empty binary"));
        }
        #[cfg(unix)]
        if self.product == Product::Executable {
            use std::os::unix::fs::PermissionsExt;
            if meta.permissions().mode() & 0o111 == 0 {
                return Err(io::Error::other("linker output is not executable"));
            }
        }
        let mut sidecars = Vec::new();
        for artifact in artifacts {
            let path = Path::new(artifact);
            let published = self.public_path(path)?;
            if path != binary {
                plan_sidecar(path, &published, &mut sidecars)?;
            }
            *artifact = published.display().to_string();
        }
        if sidecars.is_empty() {
            if let Some((path, lock)) = lock {
                lock.save(path).map_err(io::Error::other)?;
            }
            return fs::rename(binary, dest);
        }
        sidecars.push((binary.to_owned(), dest));
        binary::publish(&self.root, &self.stage, sidecars, lock)
    }

    pub(crate) fn publish(
        &self,
        stem: &str,
        artifacts: &mut Vec<String>,
        lock: Option<&(PathBuf, slime_pkg::Lockfile)>,
        on_commit: impl FnOnce(&[u8]),
    ) -> io::Result<()> {
        let receipt = format!("{stem}.slime-native.json");
        let mut names = Vec::new();
        let mut entries = Vec::new();
        for artifact in artifacts.iter() {
            let path = Path::new(artifact);
            let name = self.library_name(path)?;
            if !valid_library_name(stem, name) || names.iter().any(|existing| existing == name) {
                return Err(io::Error::other(format!("invalid native artifact {name}")));
            }
            let (bytes, digest) = library_artifact(self.path(), stem, name)?;
            entries.push(format!(
                r#"{{"name":"{}","bytes":{},"sha256":"{}"}}"#,
                json_escape(name),
                bytes,
                digest
            ));
            names.push(name.to_owned());
        }
        let body = format!(
            "{{\"schema_version\":1,\"artifacts\":[{}]}}\n",
            entries.join(",")
        );
        fs::write(self.stage.join(&receipt), &body)?;

        let work = self.stage.parent().expect("stage under writer directory");
        let ready = self.stage.join("ready");
        let mut plan = Publication::new(&self.root, &ready, &receipt, names.clone())?;
        // Even a forced rebuild can produce identical outputs. Check the
        // receipt first, then every installed member so a damaged archive
        // cannot survive just because the old receipt still matches.
        let unchanged = plan.retire.is_none()
            && same_contents(&self.stage.join(&receipt), &self.root.join(&receipt)).unwrap_or(false)
            && verified_files(&self.root, &self.root, stem, &body).is_ok();
        if !unchanged {
            fs::create_dir(&ready)?;
            if plan.wrapper == Wrapper::Included {
                fs::create_dir(ready.join("src"))?;
            }
            for name in &names {
                fs::rename(self.stage.join(name), ready.join(name))?;
            }
            fs::rename(self.stage.join(&receipt), ready.join(previous::RECEIPT))?;
            plan.guard(&body)?;
        }
        if let Some((path, lock)) = lock {
            lock.save(path).map_err(io::Error::other)?;
        }
        if unchanged {
            on_commit(body.as_bytes());
        } else {
            // A subsequent writer must finish recovery and verify every
            // member before accepting a cache hit.
            plan.pending = work.join("pending");
            fs::rename(&ready, &plan.pending)?;
            on_commit(body.as_bytes());
            plan.finish(previous::RECEIPT)?;
        }
        names.push(receipt);
        *artifacts = names
            .iter()
            .map(|n| self.root.join(n).display().to_string())
            .collect();
        Ok(())
    }
}

impl Drop for BuildOutput {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.stage);
    }
}

pub(crate) fn generated_header(path: &Path) -> io::Result<bool> {
    use std::io::Read;
    const MARKER: &[u8] = b"/* Generated by slime-interop for module `";
    if !regular(path)? {
        return Ok(false);
    }
    let mut prefix = [0; MARKER.len()];
    match File::open(path)?.read_exact(&mut prefix) {
        Ok(()) => Ok(prefix == MARKER),
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => Ok(false),
        Err(e) => Err(e),
    }
}

struct Publication<'a> {
    root: &'a Path,
    pending: PathBuf,
    receipt: String,
    archive: String,
    object: String,
    auxiliary: Vec<String>,
    retire: Option<String>,
    wrapper: Wrapper,
}

impl<'a> Publication<'a> {
    fn new(
        root: &'a Path,
        pending: &Path,
        receipt: &str,
        mut names: Vec<String>,
    ) -> io::Result<Self> {
        let stem = receipt
            .strip_suffix(".slime-native.json")
            .ok_or_else(|| io::Error::other("invalid native receipt name"))?;
        let (archive, object) = library_link_inputs(stem, &names)?;
        let wrapper = Wrapper::for_names(stem, &names)?;
        wrapper.check_destination(root, stem)?;
        let header = format!("{stem}.h");
        let retire =
            (!names.contains(&header) && generated_header(&root.join(&header))?).then_some(header);
        for name in names
            .iter()
            .chain(&retire)
            .map(String::as_str)
            .chain([receipt])
        {
            if name != rust_wrapper::SOURCE
                && Path::new(name).file_name().and_then(|n| n.to_str()) != Some(name)
            {
                return Err(io::Error::other("invalid native output name"));
            }
            library_file(root, name)?;
        }
        names.retain(|name| name != &object && name != &archive && !rust_wrapper::FILES.contains(&name.as_str()));
        if wrapper == Wrapper::Included {
            names.extend(rust_wrapper::FILES.map(str::to_owned));
        }
        Ok(Self {
            root,
            pending: pending.to_owned(),
            receipt: receipt.to_owned(),
            archive,
            object,
            auxiliary: names,
            retire,
            wrapper,
        })
    }

    fn finish(&self, staged_receipt: &str) -> io::Result<()> {
        // Withhold link inputs while replacing headers. If interrupted, a
        // missing source in pending means that move already succeeded.
        for name in [&self.receipt, &self.archive, &self.object] {
            let source = if name == &self.receipt { staged_receipt } else { name };
            if regular(&self.pending.join(source))? && regular(&self.root.join(name))? {
                fs::remove_file(self.root.join(name))?;
            }
        }
        if let Some(name) = &self.retire {
            if generated_header(&self.root.join(name))? {
                fs::remove_file(self.root.join(name))?;
            }
        }
        for name in &self.auxiliary {
            if library_file(&self.pending, name)? {
                if name == rust_wrapper::SOURCE && !directory(&self.root.join("src"))? {
                    fs::create_dir(self.root.join("src"))?;
                }
                let source = self.pending.join(name);
                let destination = self.root.join(name);
                if (name.ends_with(".h") || rust_wrapper::FILES.contains(&name.as_str()))
                    && library_file(self.root, name)?
                    && same_contents(&source, &destination).unwrap_or(false)
                {
                    // Recovery verifies the installed copy once its journal
                    // entry is gone, just as it does after a rename.
                    fs::remove_file(source)?;
                } else {
                    fs::rename(source, destination)?;
                }
            }
        }
        if self.wrapper == Wrapper::Included && directory(&self.pending.join("src"))? {
            fs::remove_dir(self.pending.join("src"))?;
        }
        for name in [&self.object, &self.archive, &self.receipt] {
            let source = self.pending.join(if name == &self.receipt { staged_receipt } else { name });
            if regular(&source)? {
                fs::rename(source, self.root.join(name))?;
            }
        }
        if staged_receipt == previous::RECEIPT {
            self.clear_guard()?;
        }
        fs::remove_dir(&self.pending)
    }
}

// Replay an interrupted publication only after verifying the complete set.
fn recover(root: &Path, work: &Path) -> io::Result<()> {
    let pending = work.join("pending");
    match pending.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Ok(m) if m.is_dir() => (),
        Ok(_) => return Err(io::Error::other("invalid native publication directory")),
        Err(e) => return Err(e),
    }
    let invalid = || io::Error::other("incomplete native publication journal");
    let mut files = Vec::new();
    let mut source_dir = false;
    for entry in fs::read_dir(&pending)? {
        let name = entry?.file_name().into_string().map_err(|_| invalid())?;
        if name == "src" {
            let path = pending.join(name);
            if !directory(&path)? {
                return Err(invalid());
            }
            source_dir = true;
            for nested in fs::read_dir(path)? {
                if nested?.file_name() != "lib.rs" {
                    return Err(invalid());
                }
                files.push(rust_wrapper::SOURCE.to_owned());
            }
        } else {
            files.push(name);
        }
    }
    if files.is_empty() && !source_dir {
        return fs::remove_dir(pending);
    }
    let guard = files.iter().find_map(|name| name.strip_suffix(previous::SUFFIX));
    let receipt = guard
        .or_else(|| files.iter().find(|n| n.ends_with(".slime-native.json")).map(String::as_str))
        .ok_or_else(invalid)?;
    let stem = receipt.strip_suffix(".slime-native.json").ok_or_else(invalid)?;
    let staged = if guard.is_some() { previous::RECEIPT } else { receipt };
    // Only guard removal and directory cleanup can follow the final rename.
    let installed = guard.is_some() && !files.iter().any(|file| file == staged);
    if installed && (files.len() != 1 || source_dir) {
        return Err(invalid());
    }
    let path = if installed { root.join(receipt) } else { pending.join(staged) };
    if !regular(&path)? {
        return Err(invalid());
    }
    let body = fs::read_to_string(path)?;
    let names = verified_files(root, &pending, stem, &body)?;
    if files.iter().any(|file| {
        file != staged && file.strip_suffix(previous::SUFFIX) != Some(receipt) && !names.contains(file)
    }) || (source_dir && !names.iter().any(|name| name == rust_wrapper::SOURCE))
    {
        return Err(invalid());
    }
    let plan = Publication::new(root, &pending, receipt, names)?;
    if guard.is_some() {
        plan.validate_guard(&body)?;
        if installed {
            plan.clear_guard()?;
            return fs::remove_dir(pending);
        }
    }
    plan.finish(staged)
}

// Both journal recovery and exact local reuse verify every member. During
// recovery a prefix may already be installed in the public directory.
pub(crate) fn verified_files(
    root: &Path,
    pending: &Path,
    stem: &str,
    body: &str,
) -> io::Result<Vec<String>> {
    let invalid = || io::Error::other("invalid native output set");
    let manifest = slime_lsp::json::parse_json(body).map_err(|_| invalid())?;
    if manifest.get("schema_version").and_then(|v| v.as_u64()) != Some(1) {
        return Err(invalid());
    }
    let entries = manifest
        .get("artifacts")
        .and_then(|v| v.as_array())
        .ok_or_else(invalid)?;
    let mut names = Vec::new();
    for item in entries {
        let name = item
            .get("name")
            .and_then(|v| v.as_str())
            .ok_or_else(invalid)?;
        if !valid_library_name(stem, name) || names.iter().any(|n| n == name) {
            return Err(invalid());
        }
        let location = if root != pending && library_file(pending, name)? { pending } else { root };
        let (bytes, digest) = library_artifact(location, stem, name)?;
        if item.get("sha256").and_then(|v| v.as_str()) != Some(&digest)
            || item.get("bytes").and_then(|v| v.as_u64()) != Some(bytes)
        {
            return Err(invalid());
        }
        names.push(name.to_owned());
    }
    library_link_inputs(stem, &names)?;
    Wrapper::for_names(stem, &names)?;
    Ok(names)
}

fn library_link_inputs(stem: &str, names: &[String]) -> io::Result<(String, String)> {
    let archive = format!("lib{stem}.a");
    let object = format!("lib{stem}.o");
    if !names.contains(&archive) || !names.contains(&object) {
        return Err(io::Error::other("incomplete native output set"));
    }
    Ok((archive, object))
}

fn valid_library_name(stem: &str, name: &str) -> bool {
    rust_wrapper::FILES.contains(&name)
        || (Path::new(name).file_name().and_then(|n| n.to_str()) == Some(name)
            && (matches!(
                name.strip_prefix(stem),
                Some(".h" | ".ll" | ".manifest.json" | ".descriptor.json" | ".wgsl" | ".msl" | ".hlsl" | ".spv")
            ) || matches!(
                name.strip_prefix(&format!("lib{stem}")),
                Some(".a" | ".o" | ".o.debug" | ".ll")
            ) || name.ends_with(".slime.iface.json")))
}

fn library_artifact(root: &Path, stem: &str, name: &str) -> io::Result<(u64, String)> {
    let path = root.join(name);
    if !library_file(root, name)? {
        return Err(io::Error::other(format!("missing native artifact {name}")));
    }
    if rust_wrapper::FILES.contains(&name) && !rust_wrapper::has_marker(&path, stem, name)? {
        return Err(io::Error::other(format!("invalid generated Rust wrapper artifact {name}")));
    }
    let (bytes, digest) = slime_pkg::sha256_reader(File::open(path)?)?;
    if matches!(name.strip_prefix(&format!("lib{stem}")), Some(".a" | ".o")) && bytes == 0 {
        return Err(io::Error::other(format!("empty native artifact {name}")));
    }
    Ok((bytes, digest))
}

#[cfg(test)]
mod tests {
    use super::normalize_archive_metadata;

    fn member(name: &str, mtime: &str, uid: &str, gid: &str, mode: &str, body: &[u8]) -> Vec<u8> {
        let mut out = format!("{name:<16}{mtime:<12}{uid:<6}{gid:<6}{mode:<8}{:<10}`\n", body.len())
            .into_bytes();
        assert_eq!(out.len(), 60);
        out.extend_from_slice(body);
        if body.len() % 2 == 1 {
            out.push(b'\n');
        }
        out
    }

    #[test]
    fn normalize_archive_metadata_zeroes_bsd_uid_gid_and_mtime() {
        let mut bytes = b"!<arch>\n".to_vec();
        bytes.extend_from_slice(&member("#1/20", "0", "501", "20", "100644", b"symdef_payload_bytes"));
        bytes.extend_from_slice(&member("#1/12", "1700000000", "501", "20", "644", b"odd"));
        bytes.extend_from_slice(&member("//", "", "", "", "0", b"longname"));

        assert!(normalize_archive_metadata(&mut bytes).expect("normalize"));
        let mut expected = b"!<arch>\n".to_vec();
        expected.extend_from_slice(&member("#1/20", "0", "0", "0", "100644", b"symdef_payload_bytes"));
        expected.extend_from_slice(&member("#1/12", "0", "0", "0", "644", b"odd"));
        expected.extend_from_slice(&member("//", "", "", "", "0", b"longname"));
        assert_eq!(bytes, expected);
        assert!(!normalize_archive_metadata(&mut bytes).expect("idempotent"));
    }

    #[test]
    fn normalize_archive_metadata_rejects_bad_magic_and_truncation() {
        assert!(normalize_archive_metadata(&mut b"not-an-ar".to_vec()).is_err());
        let mut truncated = b"!<arch>\n".to_vec();
        truncated.extend_from_slice(&member("a.o", "0", "501", "20", "644", b"abcd"));
        truncated.pop();
        assert!(normalize_archive_metadata(&mut truncated).is_err());
    }
}
