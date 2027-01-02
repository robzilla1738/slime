"""Prepare a separate macOS or Linux Clang 23 companion for an installed Slime prefix."""
import argparse
import hashlib
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess

SYSTEM = ("/usr/lib/", "/System/Library/")
LINUX_SYSTEM_SONAMES = (
    "libc.so.", "libm.so.", "libgcc_s.so.", "libstdc++.so.", "libdl.so.",
    "libpthread.so.", "librt.so.", "ld-linux-", "libffi.so.", "libedit.so.",
    "libz.so.", "libxml2.so.", "libtinfo.so.", "libbsd.so.", "libicuuc.so.",
    "libicudata.so.", "liblzma.so.", "libmd.so.",
)
DRIVERS = ("clang", "clang++", "llvm-ar", "llvm-lib", "opt")
LINKERS = ("ld64.lld", "wasm-ld", "ld.lld", "lld-link")
RESOURCES = "lib/clang/23"


def output(*cmd):
    return subprocess.check_output(cmd, text=True).strip()


def installed(tool):
    binary = shutil.which(tool)
    if not binary:
        raise ValueError(f"missing required tool {tool}")
    return Path(binary).resolve().parent.parent


def notice(source, dest):
    if not source.is_file() or not source.read_text().strip():
        raise ValueError(f"missing license notice: {source}")
    shutil.copyfile(source, dest)


def linked_libraries(binary):
    lines = output("/usr/bin/otool", "-L", binary).splitlines()
    # The first entry for a dylib is its own LC_ID_DYLIB.
    for entry in lines[2 if binary.suffix == ".dylib" else 1:]:
        dep = entry.strip().split(" (compatibility version")[0]
        if not dep.startswith(SYSTEM):
            yield dep


def dependency(source, dep, llvm, lld, notices):
    name = Path(dep).name
    candidate = (source.parent.parent / "lib" / name if dep.startswith("@rpath/")
                 else Path(dep))
    location = candidate.resolve(strict=True)
    prefix = location.parent.parent
    if not candidate.is_absolute() or location.parent.name != "lib":
        raise ValueError(f"unsupported library reference {dep}")
    if prefix not in (llvm, lld):
        # Refuse unknown non-system dependencies instead of silently shipping
        # more binaries with no corresponding notices.
        if name.startswith("libz3."):
            notice(prefix / "LICENSE.txt", notices / "z3.txt")
        elif name.startswith("libzstd."):
            notice(prefix / "LICENSE", notices / "zstd.txt")
        else:
            raise ValueError(f"unrecognized compiler dependency {dep}")
    return location


def relocate(root, llvm, lld):
    sources = {Path("bin") / tool: prefix / "bin" / tool
               for prefix, names in [(llvm, DRIVERS), (lld, LINKERS)] for tool in names}
    sources[Path("lib/libLTO.dylib")] = llvm / "lib/libLTO.dylib"
    pending = list(sources)
    while pending:
        relative = pending.pop()
        source, dest = sources[relative], root / relative
        shutil.copyfile(source, dest)
        dest.chmod(0o755)
        edits = []
        if relative.parent.name == "lib":
            edits += ["-id", f"@loader_path/{dest.name}"]
        for dep in linked_libraries(source):
            library = Path("lib") / Path(dep).name
            location = dependency(source, dep, llvm, lld, root / "licenses")
            if library not in sources:
                sources[library] = location
                pending.append(library)
            elif sources[library] != location:
                raise ValueError(f"conflicting sources for {library}")
            target = os.path.relpath(root / library, dest.parent)
            edits += ["-change", dep, f"@loader_path/{target}"]
        if edits:
            # The previous signature is intentionally invalidated on the copy.
            subprocess.run(["/usr/bin/install_name_tool", *edits, dest], check=True,
                           capture_output=True)
        subprocess.run(["/usr/bin/codesign", "--force", "--timestamp=none", "-s", "-", dest],
                       check=True, capture_output=True)
        for dep in linked_libraries(dest):
            if not dep.startswith("@loader_path/"):
                raise ValueError(f"external dependency after relocation: {dep}")
    # LLD selects its target by argv[0]. Generic 'ld' must select Mach-O.
    ld = root / "bin/ld"
    ld.write_text('#!/bin/sh\nexec "${0%/*}/ld64.lld" "$@"\n')
    ld.chmod(0o755)


def linux_notice(candidates, dest):
    for candidate in candidates:
        path = Path(candidate)
        if path.is_file() and path.read_text(errors="replace").strip():
            shutil.copyfile(path, dest)
            return
    raise ValueError(f"missing license notice: {candidates[0]}")


def linux_linked_libraries(binary):
    out = output("ldd", str(binary))
    for line in out.splitlines():
        entry = line.strip()
        if not entry or entry.startswith("linux-vdso.") or "=>" not in entry:
            continue
        soname, rest = entry.split("=>", 1)
        soname = soname.strip()
        target = rest.strip().split(" ", 1)[0]
        if target in ("not", ""):
            raise ValueError(f"unresolved library dependency {soname} in {binary}")
        if soname.startswith(LINUX_SYSTEM_SONAMES):
            continue
        yield soname, Path(target).resolve(strict=True)


def linux_bundle_libs(root, llvm, lld, notices):
    sources = {Path("bin") / tool: prefix / "bin" / tool
               for prefix, names in [(llvm, DRIVERS), (lld, LINKERS)] for tool in names}
    lto = next(iter(sorted((llvm / "lib").glob("libLTO.so*"))), None)
    if lto is None:
        raise ValueError(f"missing libLTO.so in {llvm / 'lib'}")
    sources[Path("lib") / lto.name] = lto.resolve(strict=True)
    pending = list(sources)
    while pending:
        relative = pending.pop()
        source, dest = sources[relative], root / relative
        shutil.copyfile(source, dest)
        dest.chmod(0o755)
        for soname, location in linux_linked_libraries(source):
            if soname.startswith("libz3."):
                linux_notice([location.parent.parent / "LICENSE.txt",
                              "/usr/share/doc/libz3-4/copyright"], notices / "z3.txt")
            elif soname.startswith("libzstd."):
                linux_notice([location.parent.parent / "LICENSE",
                              "/usr/share/doc/libzstd1/copyright"], notices / "zstd.txt")
            elif not soname.startswith(("libLLVM.", "libclang-cpp.", "libLTO.")):
                raise ValueError(f"unrecognized compiler dependency {soname} ({location})")
            lib_rel = Path("lib") / soname
            if lib_rel not in sources:
                sources[lib_rel] = location
                pending.append(lib_rel)
            elif sources[lib_rel] != location:
                raise ValueError(f"conflicting sources for {lib_rel}")
    # LLD selects its target by argv[0]. Generic 'ld' must select ELF.
    ld = root / "bin/ld"
    ld.write_text('#!/bin/sh\nexec "${0%/*}/ld.lld" "$@"\n')
    ld.chmod(0o755)


def write_inventory(root):
    # Write the final inventory last so an interrupted copy cannot be selected.
    inventory = []
    for file in sorted(root.rglob("*")):
        if file.is_file():
            with file.open("rb") as stream:
                digest = hashlib.file_digest(stream, "sha256").hexdigest()
            inventory.append(f"{digest}  {file.relative_to(root)}\n")
    (root / "slime-clang-v1").write_text("".join(inventory))
    print(f"Staged {len(inventory)} files in {root}")


def stage_linux(prefix, llvm, lld):
    llvm, lld = llvm.resolve(), lld.resolve()
    clang = output(llvm / "bin/clang", "--version").splitlines()[0]
    linker = output(lld / "bin/ld.lld", "--version")
    versions = [re.search(r"\b23\.\d+\.\d+\b", name) for name in (clang, linker)]
    if not all(versions) or versions[0].group() != versions[1].group():
        raise ValueError(f"expected matching Clang and LLD 23, got {clang}, {linker}")
    driver = prefix / "bin/slime-cc"
    sandbox = prefix / "bin/slime-bindgen-sandbox"
    for existing in (driver, sandbox):
        if existing.exists() or existing.is_symlink():
            raise ValueError(f"refusing to replace {existing}")
    root = prefix / "libexec/slime/llvm"
    root.mkdir(parents=True, exist_ok=False)
    for directory in ("licenses", "lib", "bin"):
        (root / directory).mkdir()
    linux_notice([llvm / "LICENSE.TXT", "/usr/share/doc/llvm-23/copyright",
                  "/usr/share/doc/clang-23/copyright"], root / "licenses/llvm.txt")
    linux_notice([lld / "LICENSE.TXT", "/usr/share/doc/lld-23/copyright"],
                 root / "licenses/lld.txt")
    linux_notice([llvm / "include/llvm/Support/LICENSE.TXT",
                  "/usr/share/doc/llvm-23/copyright"], root / "licenses/llvm-support.txt")
    linux_bundle_libs(root, llvm, lld, root / "licenses")
    repo = Path(__file__).resolve().parents[2]
    notice(repo / "LICENSE", root / "licenses/slime.txt")
    (root / "slime-abi").mkdir()
    for file in ("slime_abi_v1.h", "slime_abi_v1.c"):
        shutil.copyfile(repo / "runtime/slime-rt-abi" / file, root / "slime-abi" / file)
    shutil.copytree(repo / "tools/toolchain/portable", root / "include/slime-portable",
                    copy_function=shutil.copyfile)
    (prefix / "bin").mkdir(exist_ok=True)
    subprocess.run(["rustc", "--edition=2021", "-Copt-level=s", "-Cstrip=symbols",
                    "--remap-path-prefix", f"{repo}=/src/slime",
                    repo / "tools/toolchain/driver.rs", "-o", driver], check=True)
    home = str(Path.home())
    subprocess.run([llvm / "bin/clang", "-std=c11", "-O2", "-Wall", "-Wextra", "-Werror",
                    f"-ffile-prefix-map={repo}=/src/slime",
                    f"-ffile-prefix-map={home}=/home/build",
                    repo / "tools/toolchain/slime_bindgen_sandbox.c", "-o", sandbox],
                   check=True)
    sandbox.chmod(0o755)
    shutil.copytree(llvm / f"{RESOURCES}/include", root / f"{RESOURCES}/include",
                    copy_function=shutil.copyfile)
    libcxx = llvm / "include/c++/v1"
    if libcxx.is_dir():
        shutil.copytree(libcxx, root / "include/c++/v1", copy_function=shutil.copyfile)
    arch = platform.machine()
    runtime = Path(RESOURCES) / "lib/linux"
    (root / runtime).mkdir(parents=True)
    for name in (f"libclang_rt.builtins-{arch}.a", f"clang_rt.crtbegin-{arch}.o",
                 f"clang_rt.crtend-{arch}.o", f"libclang_rt.profile-{arch}.a"):
        src = llvm / runtime / name
        if src.is_file():
            shutil.copyfile(src, root / runtime / name)
    cpp_note = ("Bundled libc++ headers included." if libcxx.is_dir()
                else "Uses host system C++ standard library headers and runtime.")
    (root / "licenses/CHANGES.txt").write_text(
        f"{clang}\n{linker}\nSlime companion for Linux {arch}.\n"
        "ELF binaries copied unmodified; slime-cc prepends bundled lib/ to LD_LIBRARY_PATH.\n"
        f"{cpp_note}\n"
        "Includes minimal portable freestanding C11 inttypes.h (slime-cc --portable-include-dir).\n"
        "No Linux kernel headers, glibc, or system development libraries included.\n")
    write_inventory(root)


def stage(prefix, llvm, lld):
    system = platform.system()
    if system == "Linux":
        stage_linux(prefix, llvm, lld)
        return
    if system != "Darwin":
        raise ValueError("this companion requires a macOS or Linux LLVM 23 and LLD 23 installation")
    llvm, lld = llvm.resolve(), lld.resolve()
    clang = output(llvm / "bin/clang", "--version").splitlines()[0]
    linker = output(lld / "bin/ld64.lld", "--version")
    versions = [re.search(r"\b23\.\d+\.\d+\b", name) for name in (clang, linker)]
    if not all(versions) or versions[0].group() != versions[1].group():
        raise ValueError(f"expected matching Clang and LLD 23, got {clang}, {linker}")
    driver = prefix / "bin/slime-cc"
    if driver.exists() or driver.is_symlink():
        raise ValueError(f"refusing to replace {driver}")
    root = prefix / "libexec/slime/llvm"
    root.mkdir(parents=True, exist_ok=False)
    for directory in ("licenses", "lib", "bin"):
        (root / directory).mkdir()
    for component, source in [("llvm", llvm), ("lld", lld)]:
        notice(source / "LICENSE.TXT", root / "licenses" / (component + ".txt"))
    notice(llvm / "include/llvm/Support/LICENSE.TXT", root / "licenses/llvm-support.txt")
    relocate(root, llvm, lld)
    repo = Path(__file__).resolve().parents[2]
    notice(repo / "LICENSE", root / "licenses/slime.txt")
    (root / "slime-abi").mkdir()
    for file in ("slime_abi_v1.h", "slime_abi_v1.c"):
        shutil.copyfile(repo / "runtime/slime-rt-abi" / file, root / "slime-abi" / file)
    shutil.copytree(repo / "tools/toolchain/portable", root / "include/slime-portable",
                    copy_function=shutil.copyfile)
    (prefix / "bin").mkdir(exist_ok=True)
    subprocess.run(["rustc", "--edition=2021", "-Copt-level=s", "-Cstrip=symbols",
                    "--remap-path-prefix", f"{repo}=/src/slime",
                    repo / "tools/toolchain/driver.rs", "-o", driver], check=True)
    for directory in (f"{RESOURCES}/include", "include/c++/v1"):
        shutil.copytree(llvm / directory, root / directory, copy_function=shutil.copyfile)
    runtime = Path(RESOURCES) / "lib/darwin"
    (root / runtime).mkdir(parents=True)
    for name in ("libclang_rt.osx.a", "libclang_rt.profile_osx.a"):
        shutil.copyfile(llvm / runtime / name, root / runtime / name)
    (root / "licenses/CHANGES.txt").write_text(
        f"{clang}\n{linker}\nSlime companion for Darwin {platform.machine()}.\n"
        "Mach-O load paths and ad hoc signatures changed for relocation.\n"
        "Includes minimal portable freestanding C11 inttypes.h (slime-cc --portable-include-dir).\n"
        "No Apple SDK, operating system libraries or development tools included.\n")
    write_inventory(root)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("prefix", type=Path)
    parser.add_argument("--llvm", type=Path)
    parser.add_argument("--lld", type=Path)
    args = parser.parse_args()
    try:
        linker_name = "ld.lld" if platform.system() == "Linux" else "ld64.lld"
        stage(args.prefix, args.llvm or installed("clang"), args.lld or installed(linker_name))
    except subprocess.CalledProcessError as error:
        detail = error.stderr.decode(errors="replace") if error.stderr else ""
        raise SystemExit(f"cannot stage compiler bundle: {error} {detail}") from error
    except (ValueError, OSError) as error:
        raise SystemExit(f"cannot stage compiler bundle: {error}") from error
