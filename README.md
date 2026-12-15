# wcord

A native Discord client written in Rust on top of
[yhandi](https://github.com/USER12mSD4C/yhandi) - an immediate-mode UI engine -
with a focus on **speed and low memory**.

No Electron, no browser, no JavaScript runtime, no async runtime. One UI
thread, one gateway thread, one REST thread, one image thread.

```
┌───────────────────────────────────────────────────────────────────┐
│  wcord (binary)                                                   │
│  ├── wcord-ui      yhandi view: layout, input, themes, plugins     │
│  │                 (usable as a library from any yhandi app)      │
│  ├── wcord-core    Discord gateway v10, REST, bounded state caches │
│  └── yhandi_engine Vulkan/OpenGL renderer (path dependency)         │
│                                                                   │
│  ~/.config/wcord/                                                 │
│  ├── config.json   sessions (0600), theme, status, plugin toggles  │
│  ├── themes/       *.css (Vencord/BetterDiscord) or *.json          │
│  └── plugins/      native *.so plugins                             │
└───────────────────────────────────────────────────────────────────┘
```

## Screenshots

Real captures of the app (fictional demo workspace — see
`WCORD_DEMO=1` below; no real account data):

| Server view | Direct messages |
|---|---|
| ![Guild view](docs/screenshots/guild.png) | ![DM view](docs/screenshots/dm.png) |

| Voice call | Login |
|---|---|
| ![Call view](docs/screenshots/call.png) | ![Login view](docs/screenshots/login.png) |

| Bot modal form | |
|---|---|
| ![Bot modal with radio and checkbox groups](docs/screenshots/modal.png) | |

## Quick start (new here?)

**1. Install dependencies.** You need Rust (`rustup`), FFmpeg (with
libx264 and PipeWire capture support), libopus, libpulse, and a Vulkan or
OpenGL driver. On Arch: `sudo pacman -S rustup ffmpeg opus libpulse
vulkan-icd-loader mesa`. On Fedora: `sudo dnf install cargo ffmpeg-free
opus pulseaudio-libs vulkan-loader mesa-libEGL` (swap `ffmpeg-free` for
`ffmpeg` from RPM Fusion if you want libx264 screensharing). On Debian:
`sudo apt install cargo ffmpeg libopus0 libpulse0 libvulkan1 mesa-vulkan-drivers`.
A font with Material Symbols (the "Material Symbols Rounded" font) makes
the icon glyphs render; without it the app falls back to system fonts.

**2. Clone both repos side by side** (wcord expects yhandi next to it):

```bash
git clone https://github.com/USER12mSD4C/wcord
git clone https://github.com/USER12mSD4C/yhandi
cd wcord
cargo build --release -p wcord
./target/release/wcord
```

Memory-conscious builds: the release binary idles around 50 MB.

**3. Sign in.** Use the **QR code** tab: open Discord on your phone →
Settings → Scan QR Code → scan the code wcord shows. Email + password
(+ MFA code) works too. There is no token field — your session is saved
in `~/.config/wcord/config.json` (mode 0600), so you only sign in once.

**4. Just looking around?** Run `./target/release/wcord` with
`WCORD_DEMO=1` to explore a fictional workspace (servers, DMs, a call)
with no login at all. `WCORD_DEMO_SCREEN=dm|call` picks the first screen.

**5. Keeping up to date:** wcord checks GitHub Releases on startup and
offers a one-click in-place update when a newer version exists.

**Troubleshooting**

- Black/empty window → try the OpenGL backend: `WCORD_BACKEND=opengl ./target/release/wcord`.
- Something looks/sounds wrong → check `~/.config/wcord/wcord.log`;
  voice, screenshare and updates all log their stages there.
- Want a clean slate → move `~/.config/wcord/config.json` aside and relaunch.
- Microphone not heard → make sure the right input device is selected in
  Settings → Voice & Video (device names come from PipeWire/PulseAudio).

## Signing in

There is **no token field**. Two official login paths are supported:

**Email + password (default tab).** Enter the email/phone and password, then
the 6-digit authenticator code if Discord asks for a second factor
(`POST /auth/login`, then `POST /auth/mfa/totp`). This is a plain REST flow -
no browser, no web engine.

**QR code.** Open the official Discord app on your phone, scan the QR
(`Settings -> Scan QR Code`), approve. This uses Discord's Remote Auth gateway
(`remote-auth-gateway.discord.gg`, RSA-OAEP/SHA-256) and logs in whatever
account is on the phone - including accounts created with Google. No password
is involved.

The resulting session is kept like a browser cookie: in `config.json`
(mode `0600`) so the next launch is instant. Multiple accounts are supported -
switch them in Settings > Account.

Notes:

- Discord can challenge either path with an hCaptcha. wcord shows that
  instead of pretending to log in. An hCaptcha token only exists after
  hCaptcha's own JavaScript has run, so a browser-free client cannot mint one;
  a different network or account is the way around it.
- Google sign-in has no API for third-party clients at all - its consent
  screen is a Google-hosted web page. Use the QR path to log into a
  Google-created Discord account.
- Using a third-party client with a user account is against Discord's Terms
  of Service. This is your own build; decide for yourself.

## Features

**Discord protocol (`wcord-core`)**

- Gateway v10 over WSS (rustls, no OpenSSL): identify, resume, heartbeat with
  ACK tracking, zombie detection, exponential reconnect backoff,
  invalid-session handling, close-code classification.
- REST: channel history, send/edit/delete messages, typing, DM creation,
  read-state acks. Per-route rate-limit buckets, global limits, 429/5xx retries.
- QR login through the official Remote Auth gateway, with RSA-OAEP/SHA-256.
- State: guilds, channels, DMs, members, presences, roles, unread/mentions,
  typing, message history. Bounded caches: 200 messages per channel, 8192
  users, 10s typing entries, 512 decoded images.
- Snowflakes stay `u64` in memory.
- No zlib-stream compression: slightly more bandwidth, less CPU and RAM.

**UI (`wcord-ui`, on yhandi)**

- Guild rail with icons, channel/category sidebar, DM list, unread and
  mention badges. The green plus opens the add-server dialog: resolve an
  invite (and join it) or browse the public server directory
  (`/discoverable-guilds`) and join from there.
- Drag reordering everywhere, persisted locally: servers in the rail,
  DMs/GCs in the DM list, channels (within and across categories), and
  categories themselves. Dropping a server onto another server groups
  them into a folder (stacked icon; click to expand, right-click to
  rename or dissolve, drag the folder to move the whole group).
- The last opened channel per server (and last DM) is restored on launch.
- Messages: grouping, replies, markdown stripping, mention/emoji resolution,
  role colors, inline image attachments (GIFs show their first frame), file
  attachments, embeds (including embed images, so sent GIFs show up instead of
  just a link), reaction pills (click to add/remove; custom and unicode emoji
  rendered as images). Unicode emoji in message text are drawn as Twemoji
  images.
- Avatars and guild icons are real images fetched from Discord's CDN, decoded
  on a worker thread and cached on disk with a bounded memory budget.
- Composer with wrapping, cursor editing, clipboard text/images/files
  (Wayland through `wl-copy`/`wl-paste`, arboard elsewhere), attachment-only
  messages, reply and edit modes, optimistic sends with nonce de-duplication, and
  drag-and-drop file uploads with a full-window drop overlay (multipart REST,
  up to 5 files per message). The attach button opens the system file
  chooser.
- Emoji picker: insert into the composer, or react to any message (images
  included) from the hover action bar.
- Inline image attachments open in a full-window viewer at full resolution
  (click to open, click or Esc to close).
- Media attachments are playable: MP3 plays in-app (libmpg123 + PulseAudio),
  MP4 decodes with ffmpeg libraries into a live texture overlay, and other
  audio/video formats open in a system player.
- GIF picker backed by Discord's proxy, with a locally saved list (star a GIF
  to keep it in the Saved tab).
- Member list with avatars and presence; click a member to open their
  profile (banner, roles, bio, mutual servers, member since) with a Message
  button that opens the DM.
- Friends list (Friends button in the DM sidebar): friends, incoming and
  outgoing requests, blocked users, with live status, management actions
  (accept, ignore, cancel, remove, block, unblock) and add-by-username.
- Sidebar user panel with avatar, name, status and the settings button.
- Threads: nested under their parent channel, auto-joined when opened, and
  created from any message with the hover "thread" button. The threads
  browser (Active/Archived tabs with pagination) sits on top.
- Message search (`Ctrl+F`) with Discord's filter syntax (`from:@user`,
  `in:#channel`, `has:attachment`, `before:`/`after:`): instant local
  results plus a debounced server-side search, with jump-to-message.
- Bots: slash commands (per-guild/per-channel index, `/` popup walking
  commands → subcommands, positional args, live type-4 autocomplete),
  message buttons/selects, modal dialogs (text, selects, radio/checkbox
  groups, color picker, file uploads staged through Discord's upload
  service), polls, Components V2 messages (containers, sections, galleries,
  spoilers, collapsibles, overflow menus, forwarded-message cards).
- Message features: hover actions (reply, react, forward, thread, edit,
  delete), slowmode gating, local mute of channels/servers, internal
  jumps for pasted message links and invite-link handling.
- Calls: DAVE-encrypted voice (mic mute/deafen, per-user volumes that
  persist, server mute/deafen and move moderation), camera publishing,
  Go Live screenshare via the PipeWire portal picker or X11 (30/60 FPS),
  soundboard, stage channels (request-to-speak, speakers, stage topics),
  incoming-call banner with a looping ringtone. Voice input modes:
  open mic, push-to-talk (configurable key), voice activity with a
  sensitivity slider, plus RNNoise noise suppression.
- UI sounds: built-in notification/mention/sent/join/leave/connect/
  disconnect sounds and the call ringtone — every one replaceable with
  your own file in Settings → Voice & Video → Sounds.
- Server settings: Overview (icon/banner, verification level, content
  filter, notification defaults, boost level), Channels (edit name/topic/
  slowmode/NSFW/voice user limit, permission overwrites), Roles (editor
  with permissions, hoist/mentionable, icons), Invites, Bans (paginate +
  unban), Audit Log (action + actor filters, pagination), Emojis (upload/
  delete), Members (search, kick/ban, profiles), Webhooks (create/list/
  copy URL/delete), Stickers (upload/delete), AutoMod (keyword, mention
  spam and profanity-preset rules, live-synced), and scheduled guild
  events (list, RSVP, moderated create/edit/delete).
- Settings: themes, plugins, accounts, presence, notifications, UI scale,
  logout. The Account page mirrors Discord's (username/email/phone,
  Password & Security, accounts, presence, updates) with a searchable nav.
- Self-update: checks GitHub Releases on startup (twice a day at most) and
  offers a banner to download, verify, swap in, and restart into the new
  binary. See `scripts/release.sh` for publishing.
- Desktop notifications for mentions and DMs (`notify-send`).
- Vulkan or OpenGL backend (`WCORD_BACKEND=opengl`).
- Idle CPU near zero: winit `Wait` + an `EventLoopProxy` waker, redraws only
  when something changed.

**yhandi engine upgrades (this repo now uses them)**

- Real Unicode font atlas (Latin, Greek, Cyrillic, punctuation, arrows, math,
  box drawing, symbols) instead of ASCII-only, with per-glyph slots.
- Public image API: `UiCanvas::upload_image` / `UiCanvas::image`, packed into
  one atlas by both backends, with rounded-corner images in the shaders.
- Fixes generic font lookup on systems without Arial/Courier New.

**Themes**

- Built-in: `midnight`, `amoled`, `nord`, `light`.
- Native JSON themes (`examples/themes/ember.json`).
- Vencord / BetterDiscord CSS themes: wcord parses the CSS custom properties
  and maps Discord variables (`--background-primary`, `--brand-500`, ...) onto
  its tokens. No CSS engine involved.
- Drop files into `~/.config/wcord/themes/` and pick them in Settings.

**Plugins**

- Native plugins: small shared libraries loaded with `libloading`, called
  through `wcord-plugin-api` - zero scripting overhead.
- Hooks: startup, messages, channel changes, composer submissions, ticks.
  Effects: theme variables, message highlight/rewrite, composer append, send
  message, toast.
- Example: `plugins/example-highlight`.
- Enable/disable in Settings.

**Vencord compatibility**

- CSS themes: supported.
- JS plugins: cannot run in a native client (they patch Discord's web app).
  Settings > Plugins reports scanned Vencord plugins and marks behaviours
  that exist natively. Point `vencord_dir` in `config.json` at a checkout.

## Build & run

Requirements: Rust, Vulkan or OpenGL drivers, X11/Wayland. yhandi is expected
at `../yhandi/yhandi_engine` (edit `[workspace.dependencies]` if elsewhere).
System libraries used through FFI: `libopus`, `libpulse-simple`, `libmpg123`
and FFmpeg (`libavformat`, `libavcodec`, `libavutil`, `libswscale`,
`libswresample`). Icons come from the Material Symbols Rounded font when it is
installed.

```bash
cargo build --release
./target/release/wcord
WCORD_BACKEND=opengl ./target/release/wcord   # if Vulkan is unavailable
```

Environment overrides: `WCORD_BACKEND`, `WCORD_API_BASE`,
`WCORD_GATEWAY_URL`, `WCORD_INTENTS`.

## Updates

wcord checks GitHub Releases for a newer version on startup (at most twice a
day; toggle in Settings -> Account -> Updates) and shows a banner when one is
available. Accepting downloads the release binary, verifies it by running
`--version`, swaps it over the running executable, and restarts in place.

Maintainers publish a release with:

```bash
GH_TOKEN=... scripts/release.sh   # builds, then creates the GitHub release
```

The release must carry the binary asset `wcord-x86_64-linux` built from the
tagged commit. Set `WCORD_UPDATE_REPO=owner/repo` to check a fork instead.

## Using wcord-ui from yhandi

`wcord-ui` only depends on yhandi's public API (`UiCanvas`, `UiPrimitive`,
`UiTextCommand`, `UiImage`, `RenderBackend`), so any yhandi app can embed it:

```rust
let network = wcord_core::Network::spawn(waker, gateway_url, api_base, None);
let mut app = wcord_ui::WcordApp::new(network, wcord_core::Config::load(), measurer, waker);
app.bootstrap();
// then feed winit events: app.handle_event(&event, elwt, &mut backend, &window);
```

## Writing a plugin

```bash
cargo build -p wcord-plugin-example-highlight
mkdir -p ~/.config/wcord/plugins
cp target/debug/libwcord_plugin_example_highlight.so ~/.config/wcord/plugins/
```

Implement `wcord_plugin_api::WcordPlugin` and export
`wcord_plugin_abi_version`, `wcord_plugin_create` and `wcord_plugin_destroy`.
Host and plugin must be built with the same `wcord-plugin-api` version and a
compatible Rust toolchain.

## Tests

```bash
cargo test --workspace        # wcord
cd ../yhandi && cargo test -p yhandi_engine
```

Covered: snowflake parsing, cache bounds, nonce de-duplication, sidebar
ordering, gateway payloads/close codes, REST bodies/rate keys, CSS/Vencord
theme parsing, color formats, text wrapping, RSA-OAEP roundtrip, super
properties, plugin loading and Vencord metadata scanning, PNG decoding and
image thumbnailing, plus headless GUI tests that drive the real yhandi canvas
and assert the login screen, chat view and settings overlay emit the expected
primitives and text.

## Known limitations

- Voice calls work (DAVE-encrypted audio, camera video, PipeWire/X11
  screensharing, soundboard). MP4 playback includes the audio track
  (resampled to 48 kHz and PTS-paced against the video; a broken or missing
  audio device falls back to silent video instead of failing playback).
  Push-to-talk only registers while the wcord window is focused (no global
  hotkey grab).
- Discord's own saved GIFs live in account settings that the public API does
  not expose; the Saved tab is local to wcord. Trending GIFs come from
  Discord's proxy and can be sparse depending on region/account.
- The sidebar lists at most 50 threads per channel; the threads browser
  adds a paginated archived-threads view on top of the active list.
  Slash commands work from the command index (with a `/` completion popup
  covering commands, subcommands, static choices and live server-driven
  autocomplete choices).
- Login is email/password/MFA or QR; both can be captcha-challenged by
  Discord. Google sign-in has no third-party API.
- Member-list sorting is O(n log n) per frame for very large guilds.
