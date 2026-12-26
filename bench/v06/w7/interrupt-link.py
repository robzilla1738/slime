"""Stop a real W7 linker process exactly at either publication boundary."""
import os
from pathlib import Path
import runpy
import signal
import sys

_, boundary, driver, client, directory = sys.argv
target = Path(directory) / client
if boundary == "record":
    target = target.parent / ".slime-native" / (client + ".link")
elif boundary != "executable":
    raise ValueError(boundary)
replace = os.replace


def publish(source, destination, **kwargs):
    replace(source, destination, **kwargs)
    if Path(destination) == target:
        print(boundary, flush=True)
        os.kill(os.getpid(), signal.SIGKILL)


# Instrument only the publication syscall in this child. The production
# driver, compiler, dependency scan and linker all run without test flags.
os.replace = publish
sys.path[0] = str(Path(driver).parent)
sys.argv = [driver, client, directory, "--reuse-link"]
runpy.run_path(driver, run_name="__main__")
