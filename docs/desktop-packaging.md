# Packaging a desktop app

Run these from the repository root with the Slime 0.0.10 compiler on your path.

```fish
slime package apps/notes --name Notes --id dev.slime.notes
slime package apps/dispatch/desktop/linux --name Dispatch --id dev.slime.dispatch
```

The packages go to `dist/package`. Plain `main` programs use their own event loop. Slime selects the window shell automatically for games exporting `slime_app_init` and `slime_app_step`. Use `--no-window` to force the main entry point if a program offers both.

## Building for another computer

Install SDL3 and SDL3_ttf with pkg-config metadata before compiling a live desktop app. Use `--binary PATH` to package an existing executable. Use `--triple` to cross-compile with an installed target toolchain. The default and `--format all` select the installable formats for the executable's platform.

- **macOS** builds an `.app` with the non-system dylibs copied into `Contents/Frameworks`. Build on a Mac with `otool`, `install_name_tool` and `codesign`. The default signature is ad hoc for local use.
- **Linux** builds a Debian package and AppImage. Install `appimagetool` or choose `--format deb` or `--format appdir`. The latter stages an unpacked app that starts through `AppRun`.
- **Windows** builds a per-user installer with `makensis`. For a MinGW cross-build, set `SLIME_WINDOWS_SDL3_DIR` and `SLIME_WINDOWS_ACCESSKIT_DIR` to the SDK roots containing headers, import libraries and DLLs. The Start menu includes an uninstall shortcut.

Linux and Windows packaging uses `llvm-objdump` or `objdump` to identify desktop runtime imports. Add missing or additional shared libraries with repeated `--include PATH`. Put a library's notices next to it as `<filename>.LICENSE`, for example `SDL3.dll.LICENSE`. Review the notices and test on a clean target before distribution. Use `--sign-cmd` or `SLIME_SIGN_CMD` for a signing hook. The artifact path is in `SLIME_PACKAGE_ARTIFACT`.

## Opening the installed app

Launching from Finder, the Linux desktop menu, AppRun or the Windows Start menu requests desktop permission when the app first uses Desktop. **Allow Once** lasts until the app quits. Closing the prompt or pressing Escape denies access. This flow requires a binary built with the new runtime.

Direct command-line launches keep the default denial. Set `SLIME_GRANT_DESKTOP=1` for a live window or `SLIME_DESKTOP_HEADLESS=1` for a virtual screen. An explicit `SLIME_GRANT_DESKTOP=0` suppresses the prompt. These settings leave file, network and other capability grants unchanged.
