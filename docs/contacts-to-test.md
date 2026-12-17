# contacts: what to do and test by hand (2026-12-17)

## One-time: a Google client (Cloud console, free, no billing)

1. https://console.cloud.google.com → new project (e.g. "davide-contacts").
2. APIs & Services → Library → **People API** → Enable.
3. APIs & Services → OAuth consent screen (Google Auth platform → Branding/Audience): user type **External**, app name anything, your address as support and developer contact. Scope: add `https://www.googleapis.com/auth/contacts`. Add your own Google account as a **Test user**.
4. Audience → **Publish app** ("In production") for yourself only: while it stays in "Testing", Google expires the refresh token after 7 days and the sign-in has to be repeated. An unverified app shows a "Google hasn't verified this app" screen: Advanced → continue; this is fine for one's own account (no verification is needed under 100 users).
5. APIs & Services → Credentials → Create credentials → **OAuth client ID** → application type **Desktop app** → create → **Download JSON**.
6. Put the file as `~/.local/share/davide-apps/contacts/google-client.json` (`chmod 600`). No other secret is needed: the refresh token goes into the Secret Service when you sign in.

## Test

1. `davide-wm msg contacts` (or `davide-contacts`): the window opens with wa's named people (and tg's once tg writes `contacts`); the rail counts each source.
2. Ctrl+N: a form; name, a number written as `333 123 4567`, Ctrl+S: it is in the list as `+39 333 123 4567`. Enter edits it, Ctrl+D asks, Enter confirms.
3. Ctrl+G: the sign-in address is copied (and shown). Paste it in a browser, accept the "not verified" screen, grant contacts access; the browser says "Fatto"; the window syncs by itself (title "sincronizzo…") and Google's contacts appear. The Secret Service must be unlocked (the login password prompt the session asks at start).
4. Check a person present in Google and WhatsApp (same number) is one entry, "Google · WhatsApp" under the name, and that the Google name wins over the WhatsApp one.
5. Edit a Google contact's name only, Ctrl+S, Ctrl+R: on contacts.google.com the name changed and its phone labels (mobile, home) are intact. A contact you create here is created there at the next Ctrl+R.
6. Deleting here hides the contact for good; it is not deleted in Google, WhatsApp or Telegram.
7. Ctrl+Shift+G forgets the Google sign-in (and drops Google's records from the book).
8. `~/.local/share/davide-apps/contacts/export/wa` lists `jid<TAB>name`: the names of wa chats that wa shows as numbers. It is only used once wa reads it (see the report: `Store::set_name`); same for `export/tg`.

Files are plain text (`sources/`, `local`, `synced`) and can be read by hand; counts only, never share them.
