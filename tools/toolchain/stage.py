"""Prepare a separate macOS Clang 23 companion for an installed Slime prefix."""
import argparse
import hashlib
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess

SYSTEM = ("/usr/lib/", "/System/Library/")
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


def stage(prefix, llvm, lld):
    if platform.system() != "Darwin":
        raise ValueError("this companion requires a macOS LLVM 23 and LLD 23 installation")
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
        "No Apple SDK, operating system libraries or development tools included.\n")
    # Write the final inventory last so an interrupted copy cannot be selected.
    inventory = []
    for file in sorted(root.rglob("*")):
        if file.is_file():
            with file.open("rb") as stream:
                digest = hashlib.file_digest(stream, "sha256").hexdigest()
            inventory.append(f"{digest}  {file.relative_to(root)}\n")
    (root / "slime-clang-v1").write_text("".join(inventory))
    print(f"Staged {len(inventory)} files in {root}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("prefix", type=Path)
    parser.add_argument("--llvm", type=Path)
    parser.add_argument("--lld", type=Path)
    args = parser.parse_args()
    try:
        stage(args.prefix, args.llvm or installed("clang"), args.lld or installed("ld64.lld"))
    except subprocess.CalledProcessError as error:
        detail = error.stderr.decode(errors="replace") if error.stderr else ""
        raise SystemExit(f"cannot stage compiler bundle: {error} {detail}") from error
    except (ValueError, OSError) as error:
        raise SystemExit(f"cannot stage compiler bundle: {error}") from error
