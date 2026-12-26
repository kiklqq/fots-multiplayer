# fots-multiplayer

Online co-op multiplayer mod for **Flight of the Swallow**, built on [`fots-modloader`](https://github.com/kiklqq/fots-modloader).

> **Compatibility:** Tested on **Flight of the Swallow v0.23** (Windows x64 IL2CPP). No guarantee of compatibility with other game versions.
>
> *Unofficial project — not affiliated with, endorsed by, or associated with the original creator of Flight of the Swallow.*

## Screenshots

| Co-op avatars & cabin sync | ActionWheel peer interactions | Proximity RP chat & 3D bubbles |
|---|---|---|
| ![Co-op avatars in cabin](docs/images/coop-cabin.jpg) | ![Peer interaction prompt](docs/images/interact-prompt.jpg) | ![RP speech bubble](docs/images/rp-speech-bubble.jpg) |

## Features

- **Rooms & Networking**
  - Direct IP / LAN hosting over `renet2` + `renet2_netcode` UDP (ephemeral port or custom port, 60 s asset-load timeout).
  - Optional Discovery & Relay server ([`relay/`](relay/)) powering an in-game **Room Browser** (3.5 s auto-poll, live ping, player count & roster, search filter, hide-full toggle, optional salted SHA-256 room passwords).
  - Seamless **zero-reload Host Migration** via client-mirrored `ShadowLedger` — when the host disconnects in a relay room, the next peer promotes automatically without reloading the level.
  - Main-menu hosting guard (prevents creating rooms before loading a level) and multiplayer `Time.timeScale = 1.0` lock.

- **Avatars, Skins & Gear**
  - Independent cloned dummy `Proto.Character` remote avatars (never hijacking ship NPCs) with auto-assigned distinct join presets and slot-isolated persistent profiles.
  - Live character preset, skin, morphs/BlendShapes, tattoos/splats, and hair sync.
  - Full clothing, restraint, lock, struggle-security, and leash/tether synchronization on client join (preserving host's worn gear on their remote avatar while equipping clean starter clothes for joining clients) and during live play.

- **Physics, Ragdoll & Expressions**
  - 17-bone post-`PuppetMaster::OnLateUpdate` ragdoll replication (25 Hz quantized smallest-three quaternions) and standing `Shift` arm/limb override sync.
  - Smooth, twitch-free Head & Eye look replication (camera-forward sender with orbit fallback, FOV clamping, and EMA smoothing).
  - Universal action & one-shot animation replication (`Operation::PlayAnimation` and `PlayAnimationCoro`).
  - All 14 character traits & 3 emotions synced (`CharacterVitalsSync`) driving breathing, skin shine/sweat/wetness, splats, unconscious state, facial expressions, and 3D spatialized vocalizations with gag muffling.

- **Co-Op Player Interactions (`ActionWheel`)**
  - **Put on** (default action when holding a wearable/restraint) — equip a held item directly onto another player.
  - **Help Up** — help a conscious ragdolled peer stand back up.
  - **Open** — inspect and unequip another player's worn gear (**only available when the target's hands are bound**).
  - **Push** — shove a standing peer into ragdoll physics.
  - **Carry (Shoulder)** / **Carry (Front)** / **Put Down** — pick up and carry another player using vanilla `CarryingShoulder` / `CarryingDouble` attachments and live `carriersData` spring-damper anchors, release via the vanilla **Put Down** keybind (`ActionManager::CarryPutdown`), the ActionWheel, or the `F9 -> Players` button, with automatic drop on carrier ragdoll or disconnect.

- **World Sync**
  - Host-authoritative entity ledger synchronizing item pickup/drop/equip, loose rigidbody physics, dynamic prefab spawns (`fots-spawner` compatible), locks, quantities, and tethers.
  - Bidirectional Client ↔ Host door sync (runtime virtual `DoorPivoting` / `DoorAnimated` dispatch with auto-unlock) and elevator sync.

- **RP Chat (`T`)**
  - Proximity-gated in-character chat: `says` (22 m), `/w` whisper (6.5 m, fading to an inaudible emote between 6.5–22 m), `/s` shout (55 m), `/me <action>`, `/do <scene>` / `** <scene>` formatted as `* <text> (( <Name> ))`, `/roll [max]`, `/coin`, and `/help`.
  - Room-wide Out-of-Character chat (unlimited range): `/o`, `/ooc`, `(<text>)`, `((<text>))`.
  - Live `GetSpeechClarity()` speech pipeline with vitals-driven stuttering (arousal, pain, cold, exhaustion) and 3-tier phonetic gag garbling.
  - Color-coded quick-chat HUD, `F9 -> Chat` tab, and 3D floating bubbles for speech, `/me` emotes, and status alerts.

## Installation & Usage

1. Install [`fots-modloader`](https://github.com/kiklqq/fots-modloader) ([Download latest](https://github.com/kiklqq/fots-modloader/releases/latest)) (`FotS_Modded.exe` and `modloader.dll`) into your **Flight of the Swallow** game directory.
2. Download `multiplayer.dll` from the **[Latest Release](https://github.com/kiklqq/fots-multiplayer/releases/latest)** (or build from source) and copy it into `<game>/Mods/multiplayer.dll`.
3. Launch the game through **`FotS_Modded.exe`**.
4. Load a save / enter a level, press **`F9`** to open the **Multiplayer** tab:
   - **Connect:** Host or join a Relay room via the Room Browser, or expand **Advanced** for Direct IP / LAN hosting and Discovery URL configuration.
   - **Players:** View connected peers, RTT, avatar status, teleport (`TP to`), or click **Put Down** while carrying someone.
   - **Character:** Set your display name and character preset (saved per instance).
   - **Chat:** View event/chat history or send messages (or press **`T`** in-game for the quick-chat HUD).

### Building from Source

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

- `FOTS_HTTP_PORT` (default `7780`) — Discovery HTTP API port.
- `FOTS_UDP_PORT` (optional; otherwise picks a free port in `RELAY_UDP_PORT_RANGE=30000-59999`) — Opaque UDP relay port.
- `RELAY_PUBLIC_HOST` (default `127.0.0.1`) — Public IP or hostname advertised to joining clients.
- In-game, open **`F9 -> Multiplayer -> Connect -> Advanced: Discovery Server & Direct IP / LAN`**, set **Discovery URL** (e.g. `http://relay.example.com:7780`), and click **Apply** / **Refresh**.

See [`relay/README.md`](relay/README.md) for the full HTTP OpenAPI 3.1 contract, 12-byte UDP header format, and all environment variables.

## License

MIT © 2026 kiklqq
