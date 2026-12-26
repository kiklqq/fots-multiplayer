# fots-multiplayer

Online co-op multiplayer mod for **Flight of the Swallow**, built on [`fots-modloader`](https://github.com/kiklqq/fots-modloader).

> **Status:** Experimental prototype / proof of concept — not a production-grade project. Expect rough edges, bugs, and breaking changes.
>
> **Compatibility:** Tested on **Flight of the Swallow v0.23** (Windows x64 IL2CPP). No guarantee of compatibility with other game versions.
>
> *Unofficial project — not affiliated with, endorsed by, or associated with the original creator of Flight of the Swallow.*

## Installation & Usage

1. Install [`fots-modloader`](https://github.com/kiklqq/fots-modloader) ([Download latest](https://github.com/kiklqq/fots-modloader/releases/latest)) (`FotS_Modded.exe` and `modloader.dll`) into your **Flight of the Swallow** game directory.
2. Download `multiplayer.dll` from the **[Latest Release](https://github.com/kiklqq/fots-multiplayer/releases/latest)** (or build from source) and copy it into `<game>/Mods/multiplayer.dll`.
3. Launch the game through **`FotS_Modded.exe`**.
4. Pick your display name and character preset on the **Main Menu** (`F9 -> Multiplayer -> Character`), then load a save / enter a level (or join a room directly from the Main Menu) and press **`F9`**:
   - **Connect:** Host or join a Relay room via the Room Browser, click **Leave Room / Disconnect** at any time (returning to the Main Menu also disconnects cleanly), or expand **Advanced** for Direct IP / LAN hosting and Discovery URL configuration.
   - **Players:** View connected peers, RTT, avatar status, teleport (`TP to`), **Leash / Unleash**, **Reset Physics** (`MagicaCloth`), **Put Down** while carrying someone, Host **Gravity** presets (`0G` / `Ship` / `Earth`), and the **Remote Controller** panel (`Vibe` patterns, `Power: 1x / 2x / 4x / 6x`, `Inflate / Deflate`, `Zap Low / High / Stop`).
   - **Character:** Set your display name and character preset (preset switching is enabled on the Main Menu; saved per instance).
   - **Chat:** View event/chat history or send messages (or press **`T`** in-game for the quick-chat HUD).

## Screenshots

| Co-op avatars & cabin sync | ActionWheel peer interactions | Proximity RP chat & 3D bubbles |
|---|---|---|
| ![Co-op avatars in cabin](docs/images/coop-cabin.jpg) | ![Peer interaction prompt](docs/images/interact-prompt.jpg) | ![RP speech bubble](docs/images/rp-speech-bubble.jpg) |

## Features

- **Rooms & Networking**
  - Direct IP / LAN hosting over `renet2` + `renet2_netcode` UDP (ephemeral port or custom port, 60 s asset-load timeout).
  - Optional Discovery & Relay server ([`relay/`](relay/)) powering an in-game **Room Browser** (3.5 s auto-poll, live ping, player count & roster, search filter, hide-full toggle, optional salted SHA-256 room passwords).
  - Seamless **zero-reload Host Migration** via client-mirrored `ShadowLedger` — when the host disconnects in a relay room, the next peer promotes automatically without reloading the level.
  - Main-menu hosting guard & automatic disconnect on returning to the Main Menu, immediate peer teardown on leave, and multiplayer `Time.timeScale = 1.0` lock.

- **Avatars, Skins & Gear**
  - Independent cloned dummy `Proto.Character` remote avatars (never hijacking ship NPCs) with Main-Menu preset selection and slot-isolated persistent profiles.
  - Live character preset, skin, morphs/BlendShapes, tattoos/splats, and hair sync.
  - Full clothing, restraint, lock, struggle-security, and tether synchronization on client join and during live play (preserving outfits and gravity across additive elevator deck transitions).

- **Physics, Ragdoll, Poses & Expressions**
  - 17-bone post-`PuppetMaster::OnLateUpdate` ragdoll replication (25 Hz quantized smallest-three quaternions), standing `Shift` arm/limb override sync, `hop` locomotion, `Attitude` (`Submissive` / `Casual` / `Dominant`) & kneeling/crouch stance poses, and `Sittable` furniture (beds/chairs).
  - Direct-bone post-Animator head look replication (camera-forward sender with orbit fallback, FOV clamping, and EMA smoothing) and stabilized `MagicaCloth` hair/bust physics with on-demand **Reset Physics**.
  - Universal action & one-shot animation replication (`Operation::PlayAnimation` and `PlayAnimationCoro`).
  - All 14 character traits & 3 emotions synced (`CharacterVitalsSync`) driving skin shine/sweat/wetness, splats, unconscious state, facial expressions, and 3D spatialized breathing/panting/moaning & damage vocalizations with gag muffling (while muting spoken story voice-over).

- **Co-Op Player Interactions (`ActionWheel`)**
  - **Put on** (default action when holding a wearable/restraint) — mirrors the held item's full multi-level nested vanilla ActionWheel submenus (e.g. Rope's `Wear on arms...` / `Wear on legs...` / `Wear on body...` / `Wear individual...`) directly onto the target player.
  - **Open** — inspect and unequip another player's worn gear (**available when the target's hands are bound or while ragdolled**).
  - **Carry (Shoulder)** / **Carry (Front)** / **Put Down** — pick up and carry a ragdolled peer using vanilla `CarryingShoulder` / `CarryingDouble` attachments and live `carriersData` spring-damper anchors, release via the vanilla **Put Down** keybind (`ActionManager::CarryPutdown`), the ActionWheel, or `F9 -> Players`.
  - **Help Up** & **Push** — help a conscious ragdolled peer stand back up, or shove a standing peer into ragdoll physics.
  - **Co-Op Leash** (`Leash` / `Unleash` / `Yank Leash` / `Tie Here` / `Take Leash` + radial `Tie Leash Here` on world fixtures + `F9 -> Players` toggle) — 14-point gravity-aware 3D catenary chain, native movement-vector steering (`ActionManager::GetStandingMovement`) with real walking animations & collisions while standing, and spring-damper dragging while ragdolled or in 0G.
  - **Scripted RP Devices & Melee:** **Remote Controller** (`dru_larus_1` / `tape_player_robert_on_sirens`) controlling worn `egg1` (`Vibe` patterns, `1x`–`6x` power, inflate/deflate) and `zapper` / `electro_nipple_clamps` (`Zap Low/High/Stop`) with 3D bystander audio; **Bio-Injector** (`Sci-Fi Handlight` / `drive_spinning_orbit`: Sedative / Stimulant / Aphrodisiac); and 1-click **Riding Crop** `Strike`.

- **World Sync**
  - Host-authoritative entity ledger synchronizing item pickup/drop/equip, loose rigidbody physics, dynamic prefab spawns (`fots-spawner` compatible), locks, quantities, and tethers.
  - Bidirectional Client ↔ Host door & physical floor-hatch sync (`DoorPivoting` / `DoorAnimated` / `Door::Engage`), additive elevator deck transitions, and Host-authoritative **Gravity** sync (`0G`, `Ship`, `Earth`, `/gravity`).

- **RP Chat (`T`)**
  - Proximity-gated in-character chat: `says` (22 m), `/w` whisper (6.5 m, fading to an inaudible emote between 6.5–22 m), `/s` shout (55 m), `/me <action>`, `/do <scene>` / `** <scene>` formatted as `* <text> (( <Name> ))`, `/roll [max]`, `/coin`, `/gravity`, and `/help`.
  - Room-wide Out-of-Character chat (unlimited range): `/o`, `/ooc`, `(<text>)`, `((<text>))`.
  - Automatic `/me` RP actions for peer-to-peer interactions, vitals-driven speech stuttering & 3-tier phonetic gag garbling, color-coded quick-chat HUD, and remote-only 3D floating bubbles.

## Building from Source

Requires Rust (stable, `x86_64-pc-windows-msvc`):

```bash
cargo build --release
# Output: target/release/multiplayer.dll
```

## Relay & Discovery Server (`relay/`)

For NAT traversal, a public Room Browser, and zero-reload Host Migration without port-forwarding, run the bundled **TypeScript / Bun** server in [`relay/`](relay/):

- **Architecture:** Zero game logic on the server — combines a lightweight HTTP/JSON OpenAPI 3.1 room directory (`GET /v1/rooms`, `POST /v1/rooms`, `/join`, `/heartbeat`, `/host-ready`, `/leave`) with a 12-byte opaque UDP relay that forwards end-to-end encrypted `renet2_netcode` packets untouched.

### Run with Bun

```bash
cd relay
bun install
bun run start   # HTTP discovery :7780 + UDP relay (random 30000-59999 or FOTS_UDP_PORT)
bun test        # Run relay HTTP, UDP, and host-migration tests
```

### Run with Docker

```bash
cd relay
docker build -t fots-relay .
docker run -d --name fots-relay \
  -p 7780:7780/tcp \
  -p 41234:41234/udp \
  -e FOTS_UDP_PORT=41234 \
  -e RELAY_PUBLIC_HOST=relay.example.com \
  fots-relay
```

### Key Configuration & In-Game Setup

> **Required for Docker / remote VPS hosting:** You **must** set both **`FOTS_UDP_PORT`** (matching your published `-p <port>:<port>/udp` mapping) and **`RELAY_PUBLIC_HOST`** (your server's public IP or domain name); without them, remote clients will not be able to reach the UDP relay.

- `FOTS_UDP_PORT` (**required** for Docker / firewalled VPS; falls back to random `30000-59999` only for local/host-network runs) — Opaque UDP relay port.
- `RELAY_PUBLIC_HOST` (**required** for remote / VPS hosting; defaults to `127.0.0.1` locally) — Public IP or hostname advertised to joining clients.
- `FOTS_HTTP_PORT` (default `7780`) — Discovery HTTP API port.
- In-game, open **`F9 -> Multiplayer -> Connect -> Advanced: Discovery Server & Direct IP / LAN`**, set **Discovery URL** (e.g. `http://relay.example.com:7780`), and click **Apply** / **Refresh**.

See [`relay/README.md`](relay/README.md) for the full HTTP OpenAPI 3.1 contract, 12-byte UDP header format, and all environment variables.

## License

MIT © 2026 kiklqq
