# Privacy

Agentum is self-hosted: it has no Agentum server, account, telemetry or analytics. What it keeps
stays on the machines you run it on, and what it sends goes to services you set up (your mail
provider, your model server, the coding agents you run) or to the few public services listed below.

This page is the registry of both: **what is kept, where, and for how long**, and **what leaves
your machines**. A test (`privacy_md_lists_every_table` in `crates/agentum/src/db.rs`) fails when a
table is added without a line here, so the list stays complete.

- [The rule for personal data](#the-rule-for-personal-data)
- [What leaves your machines](#what-leaves-your-machines)
- [What the hub keeps](#what-the-hub-keeps)
- [What other parts keep](#what-other-parts-keep)
- [Secrets and sign-in](#secrets-and-sign-in)
- [What Agentum doesn't keep](#what-agentum-doesnt-keep)
- [Known gaps](#known-gaps)

## The rule for personal data

Mail, calendar, notes, WhatsApp, finance and meetings are only read by **your own
model**: the Ollama server in *Settings → Your model* (`AGENTUM_MAIL_LLM_URL`, local by default).
The hub never calls a cloud model API. That holds as long as the model server is yours: pointing it
at a remote host, or picking an Ollama `:cloud` model, sends everything the model reads there.
Finance is stricter: it only uses a model on your own network, and with any other it asks none,
the Chat's finance tool included.

The **Agents** side is different by design: Claude Code, Codex, OpenCode and Cursor run on your
machines but send your prompts and the files they read to their providers (Anthropic, OpenAI,
Cursor, or the provider you set for OpenCode).

## What leaves your machines

| Destination | What is sent | When |
|---|---|---|
| Your model server (`AGENTUM_MAIL_LLM_URL`) | Everything the assistant reads: mail bodies, statement PDFs as text, WhatsApp messages and voice-note transcripts, calendar, notes, finance, chat | Always; local unless you point it elsewhere |
| Your speech server (`AGENTUM_VOICE_URL`) | Your voice, WhatsApp voice notes, text read aloud | Voice features; local by default |
| Your mail servers (IMAP/SMTP) | Sign-in, mailbox reads, flags, mail you send | Per mail account |
| Google / Microsoft sign-in (`oauth2.googleapis.com`, `login.microsoftonline.com`) | OAuth codes and refresh tokens | Only with Google or Microsoft accounts |
| Your calendar servers (CalDAV, Google, `graph.microsoft.com`) | Sign-in; events you create or change | Per calendar account |
| Web Push services (Apple, Google, Mozilla, Microsoft) | Notifications, **end-to-end encrypted** (the service sees size and timing only) | Devices with notifications on; off with `AGENTUM_NO_PUSH` |
| `api.open-meteo.com`, `geocoding-api.open-meteo.com` | The brief's latitude/longitude and time zone; place names you search | Today brief and weather, when a place is set |
| `nominatim.openstreetmap.org`, `router.project-osrm.org`, `routing.openstreetmap.de` | **The place of a calendar event and your home coordinates**, for "when to leave" | Today, automatically when a home place is set (cached 30 days) |
| `html.duckduckgo.com`, `bing.com`, or your SearXNG (`AGENTUM_SEARXNG`) | The search query the chat model writes | Chat with web on (the default) |
| Any public web page | A request to the URL the chat model picks (private and LAN addresses are refused) | Chat with web on, **after you approve each page** (a link you wrote yourself opens without asking) |
| `dolarapi.com`, `api.argentinadatos.com` | Nothing personal (downloads today's ARS rates and past ones) | Finance with ARS accounts |
| `en.wikipedia.org`, `upload.wikimedia.org`, `thumb.wikimedia.org` | The name of a trip's place | Finance's Trips, when you press "Photo of the place" |
| Dashboard sources (Yahoo Finance, Hacker News, Lobsters, Reddit, YouTube, RSS, GitHub, jsDelivr, sites you monitor) | The tickers, feeds, repos and URLs you configure; `GITHUB_TOKEN` to GitHub if set | Dashboard widgets you show |
| The sites of the stories on the Dashboard, and `icons.duckduckgo.com` for their icons | The hub reads the articles for a Hacker News story's picture and for the short line under each title (written by your model, on your model server); your browser loads the stories' pictures, so their hosts see your IP address | When the Dashboard shows news |
| An email's unsubscribe link or address | One-click unsubscribe, or an email from you | When you press Unsubscribe |
| Coding agents (Anthropic, OpenAI, Cursor, your OpenCode provider) | Your prompts, the repository files and command output the agent sees, the thread's history | Every coding thread; from chat only after you approve |
| `api.anthropic.com`, `api2.cursor.sh` | The agent's own token, to read usage limits | Usage meter |
| Your git remote / GitHub | Commits, branches, PR requests | When you push, merge or open a PR |
| `ghcr.io` and the sites an agent browses | The browser image (once); the browsing itself | The project browser (Surf), on demand |
| WhatsApp (as a linked device) | What WhatsApp Web sends: history sync (30 days by default), messages you send or forward, receipts, media downloads. Never shows you online | When WhatsApp is linked |
| `bing.com`, and the sites that have the GIFs it finds (`tenor.com`, `giphy.com`, others) | The words you search, to Bing; which of its GIFs you were shown, to the site. Nothing about you or your chats, and the hub asks, not your browser | When you search in WhatsApp's GIF picker |
| From your browser: remote images in HTML mail | Your IP address and when you opened it, to the sender | Only when you press *Load them* (or chose *Always from this sender*, kept in that browser) |

Between your own machines (hub ↔ agentd, hub ↔ WhatsApp sidecar, hub ↔ Floatnote) everything goes
to the hub only.

## What the hub keeps

Everything is in one SQLite file, `<data>/agentum.db` (`AGENTUM_DATA`, default `./data`), plus the
files listed after the tables. "Until you delete it" means nothing removes it on its own.

### Mail

| Table | What | How long |
|---|---|---|
| `email_accounts` | Server, user, password or OAuth tokens (encrypted), from address | Until you delete it |
| `msg` | Headers of synced mail (from, to, cc, subject, date, flags, labels) and facts from the body: a one-line preview, an amount, a due date, an invitation's time, a sign-in code | Newest 1,500 per folder (Inbox), 800 (Sent), 300 (Junk); gone when gone from the server. A sign-in code and its preview: **1 hour** |
| `mail_body` | Opened and prefetched messages, whole | Newest 500; sign-in code emails 1 hour |
| `actlog` | What mail rules did: subject, sender, folders | 90 days |
| `folders` | Each account's folder list | Replaced on each sync |
| `uploads` | Attachments of a draft (files in `uploads/`) | 1 day |
| `kv`: `mail.drafts` | The emails you started here and haven't sent: who to, subject, text (not the attachments). They stay on the hub and don't go to your mail server's Drafts | Until you send or delete one; the newest 200 |

### Calendar

| Table | What | How long |
|---|---|---|
| `calendar_accounts` | Server, user, password or token (encrypted) | Until you delete it |
| `calendars` | Calendar names, colors, addresses | Until you delete it |
| `calendar_events` | Title, description, place, times | Synced from 90 days back to a year ahead; older events are not removed |
| `calendar_people` | Who's invited to each event | With its event |
| `calendar_tombstones` | Events deleted here, until the server hears it | Until synced |
| `calendar_done` | Events you marked done | 366 days |

### Chat (the Secretary)

| Table | What | How long |
|---|---|---|
| `chat_sessions` | Chat names | 14 days unused, unless pinned |
| `chat_messages` | Chat transcripts | With their chat |
| `memories` | Facts the model saved about you | Until you or the model delete them |
| `chat_files` | Text of files you attached (PDF, Word, Excel…) | A day after no chat refers to it |

### Agents

| Table | What | How long |
|---|---|---|
| `code_machines` | Your machines: name, a hash of their token, what they reported | Until you remove the machine |
| `code_threads` | Each thread: project, folder, branch, title, model, cost | Until you delete the thread (archived ones stay) |
| `code_events` | Whole thread transcripts: prompts, tool calls, output | With the thread |
| `code_packs` | The same, compressed, once a thread has been archived for three days | With the thread |
| `code_fts` | Search index of those transcripts | With the thread |
| `code_scheduled` | Messages waiting to be sent to a thread | Until sent |
| `plugin_kv` | Plugin data: draft text, ideas board, routines (their tasks and last runs), usage, settings | Drafts until emptied; the rest no cleanup |

### Finance

| Table | What | How long |
|---|---|---|
| `fin_accounts` | Your accounts and cards | Until you delete it (with its transactions) |
| `fin_entries` | Transactions: date, amount, name, notes | Until you delete them |
| `fin_categories`, `fin_tags`, `fin_rules` | Your categories, tags, rules | Until you delete them |
| `fin_transfers`, `fin_entry_tags`, `fin_splits` | Links between transactions, tags, splits | With their transactions |
| `fin_budgets`, `fin_budget_categories` | Budgets | No cleanup |
| `fin_goals` | Savings goals | Until you delete them |
| `fin_statements` | Card statements (PDFs in `finance/statements/`) | Until you delete them |
| `fin_mail_imports` | Which statement emails were imported | 400 days (past the 150 it looks back) |
| `fin_mail_seen` | Which emails the model already read for money | 400 days (past the 365 it looks back) |
| `fin_mail_finds` | What the model found in mail or in what your phone sent: amount, date, sender, subject | Added or dismissed: 180 days; waiting for you: until you act |
| `fin_phone` | What your iPhone's Shortcuts automations sent: a wallet or bank app's notification (app, title, text) or an Apple Pay tap (card, merchant, amount) | 7 days after the model read it; until then, kept for it |
| `fin_services`, `fin_service_paid` | The bills you pay every month (name, usual amount, due day) and which months you ticked as paid | Until you remove the service |
| `fin_service_not` | Transactions you said don't pay a service | With their transactions or the service |
| `fin_recurring_dismissed` | Recurring charges you dismissed | No cleanup |
| `fin_rates`, `fin_rate_months` | Exchange rates, today's and each month's average (not personal) | Replaced |
| `fin_trips`, `fin_trip_entries` | Your trips: name, place, dates, which transactions are part of them (photos in `finance/trips/`) | Until you delete the trip |
| `fin_trip_dismissed` | Calendar events you said aren't a trip | No cleanup |

### WhatsApp

| Table | What | How long |
|---|---|---|
| `wa_chats` | Chats: name, number, last message | Empty 1:1 chats go with their messages |
| `wa_messages` | Messages (card numbers masked, sign-in codes replaced by "code hidden"), voice-note transcripts | 30, 90 (default) or 365 days, or forever: *Settings → WhatsApp* |
| `wa_audio` | Voice notes waiting to be transcribed | Until transcribed, at most 3 days |
| `wa_calls` | Calls: chat, time, video or not | As messages |
| `wa_items` | To-dos and plans the model found in chats | As messages (marked expired after 3 days) |
| `wa_avatars` | Profile photos | Replaced on refresh |

Photos, videos and documents you open are cached in `wa-media/`, up to 1 GB (oldest go first).
*Delete all* in *Settings → WhatsApp* removes every one of these, the media cache and the model's
notes on your days. To write replies the way you do, your model is shown some of your past answers
from `wa_messages` each time; nothing it learns is stored apart from them.

### Notes, meetings, settings

| Table | What | How long |
|---|---|---|
| `notes` | Notes and to-dos | Until you delete them |
| `note_sync` | Floatnote sync revisions: note id, revision, mtime, content hash, deleted | With its note |
| `note_meta` | Which notes are pinned (note id only, no text) | Until you unpin it |
| `meetings` | Meetings from Eardrop: summary, notes, **full transcript**; for synced ones, where each take's audio is on your sync server (no audio here) | Until you delete them; a synced one while it's on the sync server |
| `wiki_pages` | Wiki: a page per person you message most, written by your own model from your WhatsApp with them and the meetings, events, mail, notes and memories that name them (summary, what's pending, facts, history), each line with the ids of its sources | Rebuilt as you talk while Wiki is on; until you delete them on the Wiki page, or leave that chat out of WhatsApp / delete WhatsApp's data |
| `wiki_marks` | Wiki: the lines you marked done or not true on a page (the line's text, which page, when) | Until you take the mark back, or the page goes |
| `recall_chunks` | Search (comes with Wiki): a copy in small pieces of your WhatsApp, mail (sender, subject, preview; not lists or bulk), meetings, notes, events and memories, each with a vector from your own embedding model | Kept in step every 10 minutes while Wiki is on: what you delete or turn off leaves it; emptied when Wiki is off |
| `recall_fts` | The full-text index of those pieces | Same as `recall_chunks` |
| `users` | Your user name and password hash (bcrypt) | Until you delete it |
| `auth_sessions` | Signed-in devices: a hash of the session, device (user agent), IP, last use | Ends 30 days after last use, and then goes; or when you sign that device out |
| `kv` | Settings and small state: your settings (name, places, servers), mail rules and state, passkeys (public keys), push subscriptions, the morning brief, WhatsApp settings and the model's notes on your days (`whatsapp.recap.*`), dashboard layout, your model's lines on public news stories (`news.gists`, four days). Journal entries written by older versions are deleted on the next start | WhatsApp recaps as messages; the rest replaced as it changes |

### Files in the data folder

| Path | What | How long |
|---|---|---|
| `agentum.db` (and `-wal`, `-shm`) | The tables above | As above |
| `.app_key` | The key that encrypts stored passwords and tokens | Permanent |
| `vapid.pem` | The key that signs push notifications | Permanent |
| `wa-media/` | WhatsApp media you opened | 1 GB cap |
| `finance/statements/` | Statement PDFs | With their statement |
| `uploads/` | Draft attachments | 1 day |
| `notes/` | Floatnote notes (Markdown); deleted ones in `notes/.deleted/` | Deleted notes 30 days |
| `icons/` | Icon cache (not personal) | No cleanup |

Logs (stdout, info level) hold counts, account names and errors, not message contents; a
notification that wasn't delivered logs its title (for mail, the sender's name).

## What other parts keep

### agentd (on each machine that runs agents)

| Where | What | How long |
|---|---|---|
| `~/.config/agentum/agentd.toml` | Hub address, machine token (mode 600) | Permanent |
| `~/.local/share/agentum/agentd.db`: `threads`, `events`, `kv` | Threads (folder, model, agent session id), transcript events until the hub has them, added projects | Events seconds; thread rows no cleanup |
| `~/.local/share/agentum/worktrees/` | A git worktree per thread | No cleanup |
| `<project>/.env` | Secrets you add in a thread's Secrets tab (mode 600, git-ignored) | Until you delete each key |
| The agents' own folders (e.g. `~/.claude/`) | Their own transcripts | Kept by each agent, not Agentum |
| Docker volume `agentum-surf-<id>-profile` | The project browser's profile: **cookies, sign-ins, history** | No cleanup |

agentd sends the hub: the machine's name, OS, load, the git repositories it finds, transcripts,
and files or diffs the web app asks for. Of `.env` files it sends key names only.

### WhatsApp sidecar (`/var/lib/agentum-wa`)

| Where | What | How long |
|---|---|---|
| `auth/` | WhatsApp link keys | Until you unlink |
| `media.db`: `media` | Media messages (caption, thumbnail, the key to download the file), places and contacts | 90 days (`AGENTUM_WA_MEDIA_DAYS`); all of it when you unlink |
| `late.jsonl` | Delivery timings, no content | Last 1,000 lines |

Chats you leave out are dropped before anything is stored or sent to the hub.

### Eardrop sync server (`/var/lib/eardrop-sync`, if you run one)

Every computer's Eardrop syncs to it: notes, summaries, **full transcripts**, folders, clients,
summary prompts and **each take's audio** (Opus and FLAC files), until you delete them in Eardrop
(a deleted note stays as a tombstone so other computers learn of it). One account, its password
hash, and the hub's superuser. The hub reads it and streams audio from it to your browser; nothing
of it leaves your machines.

### Your browser

| Where | What | How long |
|---|---|---|
| Cookie `odysseus_session` | Your session (HttpOnly) | Until you sign out; the hub ends it after 30 days unused |
| Service worker cache | The app itself; never your data (`/api/` isn't cached) | Replaced on update |
| localStorage | Your user name, unsent drafts (threads, WhatsApp, commit messages), machines and projects you picked, the emojis you used last, UI preferences | Drafts until sent; the rest until you clear site data (sign-out doesn't) |

### Floatnote (desktop)

Notes are plain Markdown in your notes folder. With a hub connection, the app syncs them through the
hub's notes API: local Markdown stays the working copy and the hub keeps a revision of each note.
Without one, Syncthing can carry them. `device.json` holds the notes folder and the device key;
`sync.json` holds the sync cursor and each note's revision and content hash (no note text).

### Copies you make

Backups, copies taken before an upgrade, and development copies of the database hold everything
above as it was, and none of the "how long" rules apply to them. Keep them readable only by the
hub's user, keep few, and note that a copy of the data folder holds `.app_key` beside the
database: the encryption doesn't protect a backup.

## Secrets and sign-in

- **Mail and calendar passwords, OAuth tokens**: encrypted (Fernet) with `<data>/.app_key`.
  Values imported from older versions may still be plain until saved again.
- **Your password**: bcrypt. **Sessions**: only a SHA-256 of the cookie is stored.
  **Passkeys**: public keys only. **Machines**: a SHA-256 of their token.
- **In plain text**: the hub's environment file (`/etc/agentum.env` or `<data>/.env`: OAuth
  client secret, WhatsApp, widget and Floatnote keys, `GITHUB_TOKEN`, the Eardrop sync server's
  superuser password), the Eardrop token
  (`kv`), each project's `.env`, Floatnote's `device.json`. Keep those files readable by their
  owner only.

## What Agentum doesn't keep

- No telemetry, analytics, crash reports or update checks to any Agentum server.
- No calls to cloud model APIs from the hub.
- Voice recordings: passed to your speech server and not stored. WhatsApp voice notes are kept
  only until transcribed (and in the media cache if you play them).
- WhatsApp sign-in codes and card numbers are hidden before storing; a sign-in code read from
  an email is wiped an hour after it arrives (the email stays in your mailbox).
- The chat's web tool refuses private and LAN addresses.

## Known gaps

What this inventory turned up that doesn't match the rest of the page yet:

- Deleting a finance account leaves its statements and their PDFs.
- On agentd, deleted threads leave their worktree (and its `.env`) and their row in `agentd.db`;
  project browser profiles are never removed.
- `wa_avatars` stay until *Delete all*.
- The chat's web search needs no approval: the query is the model's, so a crafted email could
  still try to put something in it (opening a page now needs your approval).
- Changing the speech server address doesn't ask for Touch ID, unlike the model server.
- "When to leave" sends event places and your home coordinates to OpenStreetMap services without
  a switch of its own.
