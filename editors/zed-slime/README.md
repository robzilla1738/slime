# Slime for Zed

Declarative Zed extension wiring `.slime` files to `slime lsp` and canonical `slime fmt`.

## Features via `slime lsp`

- Type- and effect-aware completions
- Rename with `prepareRename` and stale-version checks
- Signature help and inline borrow/cost inlay hints
- Code actions (`quickfix`, `refactor.extract`, `refactor.inline`, `refactor.rewrite`, `source.organizeImports`)
- Commands via `workspace/executeCommand`: `slime.extractFunction`, `slime.inline`, `slime.organizeImports`, `slime.moveModule`, `slime.moveMethod`, `slime.addMatchArms`, `slime.migrateApi`, `slime.explainType`, `slime.testExplorer`, `slime.profileFunction`, `slime.debugSession`

## Settings (`settings.json`)

```json
{
  "lsp": {
    "slime-lsp": {
      "binary": {
        "path": "slime",
        "arguments": ["lsp"]
      }
    }
  },
  "languages": {
    "Slime": {
      "format_on_save": "on",
      "inlay_hints": { "enabled": true }
    }
  }
}
```
