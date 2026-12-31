"""Validate a completed local C++ link against its actual file searches."""
import hashlib
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import stat
import subprocess
import sys


def fingerprint(path):
    if not stat.S_ISREG(path.stat().st_mode):
        raise ValueError("expected a regular linker input")
    h = hashlib.sha256()
    with path.open("rb") as stream:
        while block := stream.read(1 << 20):
            h.update(block)
    return h.hexdigest()


def encode(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":")).encode()


def digest(value):
    return hashlib.sha256(encode(value)).hexdigest()


def link_plan(command, work):
    """Recognize the two supported driver plans. No linker runs here."""
    raw = subprocess.check_output([command[0], "-###", *command[1:]], cwd=work,
                                  stderr=subprocess.STDOUT, text=True)
    commands = [shlex.split(line) for line in raw.splitlines() if line.startswith(" ")]
    if len(commands) != 1 or not commands[0]:
        return None
    args = commands[0]
    program = Path(args[0])
    tools = {Path(__file__), program}
    # Homebrew and conda-forge Clang print "clang version ..." while still driving Apple ld.
    # apple_inputs() verifies the exact "\x00@(#)PROGRAM:ld " trace header fail-closed.
    if sys.platform == "darwin" and program.name == "ld" and ("Apple clang" in raw or "clang version" in raw):
        kind = "apple"
    elif sys.platform == "linux" and program.name == "collect2":
        ld = subprocess.check_output([command[0], "-print-prog-name=ld"], cwd=work, text=True).strip()
        binary = Path(shutil.which(ld) or ld).resolve(strict=True)
        if not binary.name.endswith("ld.bfd"):
            return None
        tools.add(binary)
        kind = "bfd"
        # GCC creates a fresh scratch path for the LTO resolution output.
        args = ["-plugin-opt=-fresolution=<temporary>" if
                re.fullmatch(r"-plugin-opt=-fresolution=/.*/cc[A-Za-z0-9]+[.]res", a)
                else a for a in args]
    else:
        return None
    for i, arg in enumerate(args):
        if arg in ("-lto_library", "-plugin"):
            tools.add(Path(args[i + 1]))
        if arg.startswith("-plugin-opt=/"):
            tools.add(Path(arg.split("=", 1)[1]))
    # Apple ld silently drops missing -L directories from dependency_info.
    # A later mkdir can change resolution even with an identical driver plan.
    searches = set()
    for i, arg in enumerate(args):
        if arg.startswith(("-L", "-F")):
            searches.add(arg[2:] or args[i + 1])
    if "-syslibroot" in args:
        sdk = Path(args[args.index("-syslibroot") + 1])
        searches.update(("/usr/local/lib", "/usr/lib", "/System/Library/Frameworks", "/Library/Frameworks"))
        searches.update(str(sdk / d.lstrip("/")) for d in list(searches) if d.startswith("/"))
    locations = []
    for name in sorted(searches):
        path = work / name
        try:
            if not stat.S_ISDIR(path.stat().st_mode):
                return None
            locations.append((name, str(path.resolve(strict=True))))
        except FileNotFoundError:
            locations.append((name, None))
    plan = [s.replace(str(work), "<stage>") for s in args]
    identities = [(str(p.resolve(strict=True)), fingerprint(p)) for p in sorted(tools)]
    return kind, digest([kind, plan, identities, locations])


def apple_inputs(trace, exe):
    raw = trace.read_bytes()
    if not raw.startswith(b"\x00@(#)PROGRAM:ld ") or not raw.endswith(b"\x00"):
        raise ValueError("unknown Apple linker trace")
    records = {16: set(), 17: set(), 64: set()}
    for item in raw[1:-1].split(b"\x00")[1:]:
        if len(item) < 2 or item[0] not in records:
            raise ValueError("unknown dependency record")
        records[item[0]].add(os.fsdecode(item[1:]))
    if records[64] != {str(exe)}:
        raise ValueError("inconsistent linker output")
    return records[16], records[17]


def gnu_inputs(trace, exe, stdout):
    if not stdout.startswith("GNU ld "):
        raise ValueError("unknown GNU linker trace")
    opened, absent = set(), set()
    for line in stdout.splitlines():
        if line.startswith("attempt to open "):
            name, status = line[len("attempt to open "):].rsplit(" ", 1)
            if status not in ("succeeded", "failed"):
                raise ValueError("unknown GNU search result")
            (opened if status == "succeeded" else absent).add(name)
    rule = trace.read_text().split("\n\n", 1)[0].splitlines()
    if not rule or rule[0].rstrip(" \\") != str(exe) + ":":
        raise ValueError("inconsistent GNU dependency target")
    dependencies = {line.strip().rstrip(" \\") for line in rule[1:]}
    if dependencies != opened:
        raise ValueError("dependency file and search trace disagree")
    return opened, absent


def input_digest(names, work):
    # Retain both the search path and its resolved destination. A previously
    # absent library taking priority must also change the fingerprint.
    state = []
    for name, required in names:
        path = work / name.replace("<stage>", str(work))
        if required:
            state.append((name, str(path.resolve(strict=True)), fingerprint(path)))
        else:
            try:
                path.stat()
            except FileNotFoundError:
                continue
            raise ValueError("previously absent linker candidate appeared")
    return digest(state)


class Link:
    def __init__(self, command, output, obj, archive):
        self.command = command
        self.exe = Path(command[-1])
        self.work = self.exe.parent
        self.output = output
        self.record = output.parent / ".slime-native" / (output.name + ".link")
        self.local = {str(obj), str(archive)}
        self.trace = self.work / "dependencies"

    def prepare(self):
        # Overlap tool and library hashing with preprocessing. Object and
        # archive digests are checked separately after the object lookup.
        try:
            self.plan = link_plan(self.command, self.work)
        except (OSError, ValueError, subprocess.CalledProcessError):
            self.plan = None
        if not self.plan:
            return None
        try:
            if not stat.S_ISREG(self.record.lstat().st_mode):
                return None
            saved = json.loads(self.record.read_bytes())
            seal = saved.pop("seal")
            if seal != digest(saved) or saved["plan"] != self.plan[1]:
                return None
            if not stat.S_ISREG(self.output.lstat().st_mode) or not os.access(self.output, os.X_OK):
                return None
            if saved["mode"] != self.output.stat().st_mode or saved["exe"] != fingerprint(self.output):
                return None
            if saved["inputs"] != input_digest(saved["names"], self.work):
                return None
            return saved["key"]
        except (OSError, ValueError, KeyError, TypeError, AttributeError, RecursionError):
            return None

    def run(self, key):
        if not self.plan:
            subprocess.run(self.command, cwd=self.work, check=True)
            return "bypass"
        apple = self.plan[0] == "apple"
        flag = "-Wl,-dependency_info,dependencies" if apple else "-Wl,--verbose,--dependency-file,dependencies"
        result = subprocess.run([*self.command[:-2], flag, *self.command[-2:]], cwd=self.work,
                                stdout=subprocess.PIPE, check=True)
        try:
            if apple:
                opened, absent = apple_inputs(self.trace, self.exe)
            else:
                opened, absent = gnu_inputs(self.trace, self.exe, result.stdout.decode())
            if not self.local <= opened or not absent or not opened - self.local:
                return "bypass"
            names = [(name.replace(str(self.work), "<stage>"), required)
                     for files, required in [(opened - self.local, True), (absent, False)]
                     for name in sorted(files)]
            saved = dict(plan=self.plan[1], key=key, exe=fingerprint(self.exe), mode=self.exe.stat().st_mode, names=names,
                         inputs=input_digest(names, self.work))
            saved["seal"] = digest(saved)
            tmp = self.work / "link-record"
            tmp.write_bytes(encode(saved))
            # A crash before executable publication leaves a mismatched
            # digest, which can only force another link.
            os.replace(tmp, self.record)
            return "miss"
        except (OSError, ValueError):
            return "bypass"
