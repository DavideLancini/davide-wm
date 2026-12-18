# mail: what to do and test by hand (2026-12-17)

The app was built and tested only against mock IMAP and SMTP servers (`cargo test -p mail`): nothing has touched a real account. Gmail and Outlook need an OAuth client that only you can create; iCloud needs an app-specific password.

## The accounts file

`~/.config/davide-apps/mail`, one block per account, a blank line between blocks (`#` starts a comment). Nothing secret goes in it: a Google "client secret" of a Desktop app is not confidential, and Microsoft's public client has none.

```
account: Personale
address: me@gmail.com
name: Il Mio Nome            # shown as the sender
provider: gmail
client-id: 123456789-abc.apps.googleusercontent.com
client-secret: GOCSPX-...

account: Lavoro
address: me@outlook.com
provider: outlook
client-id: 00000000-0000-0000-0000-000000000000
tenant: common               # a work account may need its tenant's id or name
# smtp: smtp-mail.outlook.com:587 starttls   # personal outlook.com/hotmail: this host; Microsoft 365: the default smtp.office365.com

account: iCloud
address: me@icloud.com
provider: icloud
# user: appleid@example.com  # only if the Apple ID is not the iCloud address
```

Other keys: `imap: host:port tls|none`, `smtp: host:port tls|starttls|none`, `auth: password|oauth` (custom servers), `save-sent: yes|no` (default: no for Gmail and Outlook, which file sent mail themselves; yes otherwise), `fetch: 500` (headers kept per folder). A mistake in a block is reported in the window and the block is skipped.

## Importing the accounts of other clients

`davide-wm msg mail-import` (or Ctrl+I in the window, or `cargo run -p mail --bin mail-import [-- --write]` for a dry run in the terminal) reads the account *definitions* of Betterbird/Thunderbird (every profile's `prefs.js`: server, port, security, user name, identity, SMTP server, reply-to, signature) and aerc (`accounts.conf`: host, user, port), and adds the new ones to the accounts file. The old file is copied to `mail.bak-<time>` before a change; an account already in the file (same address, same server) is left alone, so it is safe to repeat. Gmail, Outlook and iCloud accounts get the presets; other servers get their `imap:` and `smtp:` lines. POP3 accounts are not imported (this app is IMAP only). Betterbird's local copies of the mail are not imported either: the IMAP sync rebuilds the cache.

**Passwords** (iCloud, and any other plain password account, like a company's own IMAP/SMTP server): with the person's say-so, the import also decrypts Betterbird's saved password for each such account straight from its own files (`key4.db`, `logins.json`) and puts it in the compositor's Secret Service, under the mail app's own entry — never in a file, never logged, never shown. This only reads what Betterbird itself encrypted with no primary (master) password; if one is set, the check this does first fails on purpose and nothing is written, so the account is left to ask in the window as usual. Nothing of this touches Gmail or Outlook's saved sign-in: those are OAuth refresh tokens issued to Mozilla's own client id, not ours to use, and are never read.

An imported account with nothing recovered has no secret. The rail shows only the account's address with a warning triangle (orange: password or sign-in; red: OAuth client), no text; choosing the account says what it lacks in the pane's header and shows the prompt, one account at a time: **serve la password** (the window asks, Enter keeps it in the Secret Service), **serve l'accesso** (Enter opens the browser sign-in), **serve il client OAuth** (Gmail and Outlook accounts: `client-id`, and for Google `client-secret`, are not in the file yet, see below; Betterbird's own client ids belong to Mozilla and cannot be reused). **Gmail only** has a second way that needs no Google Cloud project: an **app password** (`myaccount.google.com/apppasswords`, with 2-step verification on), set with `auth: password` in the account's block instead of a client id; the window's prompt for a Gmail account missing its client offers this explicitly. Outlook has no such shortcut: Microsoft no longer allows plain passwords over IMAP, so it needs the Entra client id either way.

## Google (Gmail): what you create

1. https://console.cloud.google.com, new project (e.g. "davide-mail").
2. APIs & Services, Library: enable the **Gmail API** (not used by the app, which speaks IMAP and SMTP, but the consent screen only lets you add Gmail's scope once it is enabled).
3. OAuth consent screen (Google Auth platform): user type **External**, app name anything, your address as support and developer contact. Data access, add the scope `https://mail.google.com/` ("Read, compose, send, and permanently delete all your email from Gmail"). Add your own account as a **Test user**.
4. Audience, **Publish app** ("In production"), for yourself only: while it stays in "Testing" Google expires the refresh token after 7 days and the sign-in has to be repeated. An unverified app shows "Google hasn't verified this app": Advanced, continue. This is fine for your own account (no verification below 100 users).
5. Credentials, Create credentials, **OAuth client ID**, application type **Desktop app**. Copy the client ID and the client secret into the block (`client-id`, `client-secret`).
6. IMAP must be on in Gmail (Settings, Forwarding and POP/IMAP).

## Microsoft (Outlook, Microsoft 365): what you create

1. https://entra.microsoft.com, Identity, Applications, **App registrations**, New registration. Name anything. Supported account types: "Accounts in any organizational directory and personal Microsoft accounts" (for outlook.com/hotmail or both); for a work account only, the single-tenant option and then `tenant:` in the block.
2. Redirect URI: platform **Mobile and desktop applications** (public client), value `http://localhost` (the app listens on a random local port; for `localhost` Microsoft ignores the port).
3. Authentication: **Allow public client flows** = Yes.
4. API permissions, Add a permission, APIs my organization uses, **Office 365 Exchange Online**, Delegated permissions: `IMAP.AccessAsUser.All` and `SMTP.Send`; and from Microsoft Graph `offline_access`. (The app asks for exactly `https://outlook.office.com/IMAP.AccessAsUser.All`, `https://outlook.office.com/SMTP.Send` and `offline_access`.)
5. Copy the **Application (client) ID** into the block (`client-id`). No secret.
6. A work account: the mailbox must have IMAP and Authenticated SMTP enabled by the Exchange administrator, and the organisation may require an administrator's consent to the permissions. A personal account: IMAP is on; use `smtp: smtp-mail.outlook.com:587 starttls`.

## iCloud

appleid.apple.com, Sign-In and Security, **App-Specific Passwords**, generate one. Put the block above in the file; the window asks for the password the first time (it is kept in the Secret Service, never in a file). `imap.mail.me.com:993` and `smtp.mail.me.com:587` are the defaults.

## Test

1. `davide-wm msg mail` (or `davide-mail`). The Secret Service must be unlocked (the login password prompt of the session). With no accounts file the window says what to write.
2. **iCloud first** (no OAuth): the window asks for the password, then shows the folders (Posta in arrivo, Bozze, Inviata, Archivio, Cestino, Spam) and the last 500 headers. Choose a message with the arrows: it is fetched and shown, and marked read (also on the server: check on another client).
3. **Gmail / Outlook:** the window says "Accedi": Enter, the address goes to the clipboard; paste it in a browser, accept the "not verified" screen (Google), grant access; the browser says "Fatto" and the folder opens by itself. Ctrl+Shift+G forgets the sign-in.
4. Mark read/unread (Ctrl+U), star (Ctrl+S), archive (Ctrl+B), delete (Delete: goes to the trash; Delete in the trash asks, then deletes for good): each is also done on the server. On Gmail "archive" moves the message out of the inbox (to All Mail).
5. Write (Ctrl+N): type two letters of a name in the address book in To: its addresses are offered (arrows, Tab or Enter). Ctrl+Enter sends. Check the message arrives, and that Sent has a single copy (if Outlook shows none, add `save-sent: yes` to its block; if Gmail shows two, it is `no` there). Reply (Ctrl+R), reply all (Ctrl+Shift+R), forward (Ctrl+F): the quote, the subject prefix and the threading (the reply shows under the original in the other client).
6. Ctrl+S in the editor saves a draft; Esc asks before discarding; in Bozze, Enter continues a draft; sending it removes it from Bozze.
7. Send yourself an HTML newsletter and a message with attachments: the text appears converted (no images loaded, links shown as `text (https://...)`), the attachments are listed; click one or press Alt+1 to save it in `~/Downloads` (a name that exists gets ` (1)`). Nothing is ever opened.
8. Leave the window open and send yourself a message from elsewhere: it appears within seconds (IDLE). Close the window: the connections close (the app ends 30 s later).
9. The people you wrote to are in `~/.local/share/davide-apps/contacts/sources/mail` (read by the contacts app at its next start: the Mail tab and merged with the same address elsewhere).
10. `~/.local/share/davide-apps/mail/mail.log` says what it did (commands, IMAP verbs and answers, SMTP codes, durations, errors); no passwords, tokens, headers, bodies or addresses. Counts only, if you ever share it. The cache is plain files: `~/.local/share/davide-apps/mail/<account>/<folder>/{cur,new,tmp,index}`.

If an account says "rifiutato dal server": for Gmail check that IMAP is on and the scope was added; for Outlook that the permissions and "Allow public client flows" are set, and (work) that the mailbox has IMAP and SMTP AUTH on. The log line after `imap S:` or `smtp S:` has the server's reason.
