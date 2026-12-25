# Kanbanflow Application

[![Build/Release](https://github.com/metawave/kanbanflow-app/actions/workflows/build.yml/badge.svg)](https://github.com/metawave/kanbanflow-app/actions/workflows/build.yml)

This app wraps the great kanbanflow.com application as a standalone app, built with [Tauri 2](https://tauri.app).

![Screenshot](screenshot.png)

## Usage

Login with your credentials and get work done!

Use the menu to increase/decrease the zoom-factor, to go back or forward in the page history, to go to the start page, to open the current page in the system browser, and to reload the webapp, when you run into unexpected behaviour.

On start, the app opens the KanbanFlow page that was open when it was last used (a board, the reports, the settings, …). If the app was last on a page of another host, such as an SSO login, it opens `https://kanbanflow.com` instead. **Navigate → Go to Start Page** returns to the start page at any time.

| Action        | macOS                  | Windows/Linux            |
| ------------- | ---------------------- | ------------------------ |
| Zoom In       | `Cmd` `=` or `Cmd` `+` | `Ctrl` `=` or `Ctrl` `+` |
| Zoom Out      | `Cmd` `-`              | `Ctrl` `-`               |
| Reset Zoom    | `Cmd` `0`              | `Ctrl` `0`               |
| Reload Webapp | `Cmd` `R`              | `Ctrl` `R`               |
| Back          | `Cmd` `[`              | `Alt` `Left`             |
| Forward       | `Cmd` `]`              | `Alt` `Right`            |
| Close Window  | `Cmd` `W`              | –                        |
| Minimize      | `Cmd` `M`              | –                        |
| Full Screen   | `Ctrl` `Cmd` `F`       | –                        |

KanbanFlow notifications (e.g. when a Pomodoro ends) are shown as system notifications. Clicking one
brings the app window to the front.

When a download from KanbanFlow (an attachment, an export, …) finishes, a system notification shows
the saved file name and location, or reports that the download failed. Where the saved path is known,
clicking the notification reveals the file in the file manager. On macOS, allow notifications for KanbanFlow App when asked (or
later in System Settings, Notifications).

## Development

Requirements: Node.js and Rust (`mise install` sets up both from `mise.toml`) plus the
[Tauri prerequisites](https://tauri.app/start/prerequisites/) for your platform (on macOS: Xcode Command Line Tools).

```sh
npm install
npm start             # run the app in development mode
npm run lint          # clippy
npm run dist          # build the installers for the current platform
npm run dist:unsigned # same, without the updater signing key
```

## Releases and updates

Pushing a tag `v*` builds all platforms and creates a draft release on GitHub.

Regular pushes only run the formatting and Clippy checks. To get test installers of a branch, start the workflow manually (Actions, Build/Release, Run workflow); they are uploaded as artifacts of the run.

The app checks `latest.json` of the latest GitHub release for updates at startup and on demand via
**Check for Updates…** (Help menu, on macOS in the app menu). Updates must be signed:

1. Generate a key pair once: `npx @tauri-apps/cli signer generate -w ~/.tauri/kanbanflow-app.key`
2. Add the private key and its password as repository secrets `TAURI_SIGNING_PRIVATE_KEY` and
   `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`.
3. Put the public key into `plugins.updater.pubkey` and set `bundle.createUpdaterArtifacts` to
   `true` in `src-tauri/tauri.conf.json`.
