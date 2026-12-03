# Google Drive

File → Google Drive lets people sign in with their Google account, save projects to
their Drive and open them again on another computer. This page explains how it works
and how to set up the Google side, which has to be done once by the maintainer.

## How it works

- **Narrow access.** The app asks only for the `drive.file` permission: it can see
  and change the files it created itself, nothing else in the user's Drive. Google
  rates this permission non-sensitive, so the app needs no paid security review.
- **Sign-in in the browser.** The app opens Google's sign-in page in the user's
  browser. Google then sends the browser back to a one-off address on the user's
  own computer (`http://127.0.0.1:<random port>`), where the app picks up the
  answer. PKCE ties that answer to the app instance that asked for it.
- **Remembered sign-in.** The long-lived token is kept in Windows Credential Manager
  as `HorizonGantt/google-drive`. Sign out removes it and withdraws the app's access
  at Google. People can also remove the access at
  <https://myaccount.google.com/permissions>.
- **Files.** New projects go into a "Horizon Gantt" folder in the user's Drive. The
  app keeps a working copy of each Drive project in
  `%LOCALAPPDATA%\HorizonGantt\Drive`; saving writes the copy and then uploads it.
  Before replacing a file in Drive the app checks that nobody else saved it in the
  meantime; if someone did, it asks whether to save a new file or overwrite.
- **Cost.** The Drive API is free at the app's scale (the limits are per minute and
  far above what opening and saving projects needs).

Projects uploaded to Drive some other way (dragged into drive.google.com, say) don't
appear in the app's list: with `drive.file` the app only sees its own files. Open
them with File → Open from a Google Drive for desktop folder instead.

## One-time setup in Google Cloud

You need a Google account; no billing account or payment card is required.

1. Go to <https://console.cloud.google.com/> and create a project, for example
   "Horizon Gantt".
2. **APIs & Services → Library**: find **Google Drive API** and click **Enable**.
3. **Google Auth Platform → Branding** (the OAuth consent screen): app name
   "Horizon Gantt", a support email, the logo (`assets/icon-256.png`) and the
   developer contact. Under **Audience** choose **External**.
4. **Google Auth Platform → Data Access**: add the scope
   `https://www.googleapis.com/auth/drive.file` (listed as non-sensitive).
5. **Google Auth Platform → Clients → Create client**: type **Desktop app**, name
   "Horizon Gantt". Copy the **client ID** and **client secret**. (A desktop app
   can't keep a secret; Google knows this and still asks for it. Keep it out of
   the repository anyway.)
6. While the app is in **Testing** (Audience page), only the test users you add
   there can sign in, at most 100. When it should work for everyone, click
   **Publish app**. With only `drive.file` Google doesn't require a security
   assessment, but it may ask you to verify the app's name and logo before it
   shows them on the consent screen.

## Building with Drive support

The client is read at build time from two environment variables. Builds without
them work as before; their Google Drive menu says Drive isn't set up.

For a local build:

```powershell
$env:HORIZON_GANTT_GOOGLE_CLIENT_ID = "1234-abc.apps.googleusercontent.com"
$env:HORIZON_GANTT_GOOGLE_CLIENT_SECRET = "GOCSPX-..."
cargo run
```

The same variables set when the app *starts* override the built-in client, which
is handy for trying a different Google Cloud project without rebuilding.

For releases, add both as repository secrets (**Settings → Secrets and variables →
Actions → New repository secret**) named `HORIZON_GANTT_GOOGLE_CLIENT_ID` and
`HORIZON_GANTT_GOOGLE_CLIENT_SECRET`. `release.yml` passes them to the release build.

## For contributors

The Drive code lives in `crates/gantt-drive` (sign-in, Drive calls, Credential
Manager) and `crates/horizon-gantt/src/drive_ui.rs` (menu, windows, background
thread). `cargo test -p gantt-drive` runs the sign-in and file transfer against a
small fake Google server, so no account or network is needed.
