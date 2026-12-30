# Slime for VS Code

Colors `.slime` files and connects VS Code to the Slime language server, which shows errors as you type.

The extension is not packaged for the Marketplace here. To try it from this repository, build the `slime` command ([instructions](../../README.md#try-slime-from-source)), put it on your `PATH`, and start VS Code from the repository root:

```sh
code --extensionDevelopmentPath="$PWD/editors/vscode-slime" packages/rate_limiter
```

| Setting | Default | What it does |
|---|---|---|
| `slime.lsp.enabled` | `true` | Turns the language server on or off |
| `slime.lsp.path` | `slime` | The program that runs the language server |
| `slime.lsp.args` | `["lsp"]` | Its arguments |
| `slime.cli.path` | `slime` | The program used to compare saved files |

In a trusted workspace, the Command Palette also has **Slime: Review Package or File Changes**, **Slime: Inspect Retained Case** and **Slime: Compare Saved File Against Baseline**.

After changing the extension, run `node tools/validate_editor.mjs` from the repository root.
