"""Load sealed cases as data. Only structural validation runs the private generators."""

from functools import lru_cache
import importlib.util
import json
import sys

import freeze_lib


@lru_cache(maxsize=1)
def frozen() -> dict[str, list[dict]]:
    path = freeze_lib.verify_challenge() / "cases.json"
    return json.loads(path.read_text(encoding="utf-8"))


def corpus(bundle=None) -> dict[str, list[dict]]:
    path = (bundle or freeze_lib.verify_challenge()) / "__init__.py"
    spec = importlib.util.spec_from_file_location("sealed_challenge", path)
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module.corpus()
