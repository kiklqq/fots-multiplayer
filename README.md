# fots-multiplayer

Online co-op multiplayer mod for **Flight of the Swallow**.

> **Compatibility & Version Warning:** Tested on **Flight of the Swallow v0.23** (Windows). **There is currently no automatic game-version or mod-version check when connecting** — all players in a room must manually make sure they are running the exact same version of the game and the same version of `fots-multiplayer`, or syncing may fail or crash.

## Install

1. Install **[`fots-modloader`](https://github.com/kiklqq/fots-modloader)** ([Download latest](https://github.com/kiklqq/fots-modloader/releases/latest)) (`FotS_Modded.exe` and `modloader.dll`) into your **Flight of the Swallow** game folder.
2. Download `multiplayer.dll` from the **[Latest Release](https://github.com/kiklqq/fots-multiplayer/releases/latest)** and place it in `<GameFolder>/Mods/multiplayer.dll`.
3. Launch the game with **`FotS_Modded.exe`**.
4. On the **Main Menu**, press **`F9` -> Multiplayer -> Character** to set your display name and pick your character preset.
5. Either load into a save and **Host** a room, or **Join** a friend's room from the Room Browser (even right from the Main Menu):
   - **Connect:** Browse and join online rooms (with optional room passwords), host your own room, leave cleanly at any time, or expand **Advanced** for Direct IP / LAN and custom Relay server addresses.
   - **Players:** See who's connected, ping, teleport to a player (`TP to`), **Leash / Unleash**, **Reset Physics** if hair/cloth glitches, **Put Down** while carrying someone, change **Gravity** (Host: `0G` / `Ship` / `Earth`), and use the **Remote Controller** panel.
   - **Character:** Choose your name and character preset (preset switching is available on the Main Menu).
   - **Chat:** View chat history or press **`T`** in-game for quick RP chat.

## Screenshots

| Co-op sitting & ragdoll sync | Kneeling poses & Leash / Interact prompt | Proximity RP chat & bubbles |
|---|---|---|
| ![Co-op sitting and ragdoll sync](docs/images/coop-ragdoll-sit.jpg) | ![Kneeling pose and player interaction prompt](docs/images/coop-kneel-interact.png) | ![RP speech bubble](docs/images/rp-speech-bubble.jpg) |

| Room Browser & hosting in-game | Connect & Relay / LAN menu | Character preset selector |
|---|---|---|
| ![Hosting a co-op room in-game](docs/images/host-room-browser.png) | ![Connect and Relay settings](docs/images/connect-menu.png) | ![Character profile and preset selector](docs/images/character-presets.png) |

## What's Included

- **Rooms & Co-Op Hosting**
  - Built-in **Room Browser** via an optional Relay server (no port forwarding needed), plus Direct IP / LAN mode.
  - Optional password-protected rooms and automatic **Host Migration** — if the host leaves a relay room, another player takes over without reloading the ship.
  - Clean disconnect when leaving a room or returning to the Main Menu.

- **Synced Characters, Outfits & Gear**
  - Every player appears as their own character with synced presets, skin, body morphs, tattoos, and hair.
  - Synced clothing, restraints, locks, struggle progress, and tethers — preserved when joining mid-game or taking elevators between decks.

- **Poses, Ragdoll & Expressions**
  - Smooth synced movement, ragdoll physics, kneeling & Attitude poses (`Submissive` / `Casual` / `Dominant`), arm posing (`Shift`), sitting/lying on furniture (beds, chairs), head-tracking, and stabilized hair/body physics.
  - Synced facial expressions, sweat/shine effects, unconscious state, and 3D breathing/moaning & reaction sounds (with gag muffling and story voice-over muted).

- **Player-to-Player Interactions**
  - **Put On:** Hold any clothing or restraint and use the full vanilla multi-level radial menu directly on another player (for example, choosing specific rope ties on arms, legs, or body).
  - **Open:** Inspect and remove another player's worn items (available when their hands are bound or they are ragdolled).
  - **Carry & Put Down:** Pick up a ragdolled player over your shoulder or in front of you, and set them down anytime.
  - **Help Up & Push:** Help a downed player back onto their feet, or shove a standing player down.
  - **Co-Op Leash:** Attach, yank, hand over, or tie a 3D leash to world objects — pulls standing players naturally with walking animations and collisions, or drags ragdolled/0G players smoothly.
  - **Interactive RP Items:**
    - **Remote Controller (`F9 -> Players`)** — control another player's worn vibrator (`Vibe` patterns, continuous `0.0`–`6.0` intensity slider, inflate/deflate) or shock devices (`Zap Low / High / Stop`) directly from the Players tab (no physical item required) with 3D sound and floating `"buzz.."` / `"zap!"` feedback.
    - **Bio-Injector** — inject Sedative, Stimulant, or Aphrodisiac effects.
    - **Riding Crop** — 1-click strike interaction.

- **Shared World**
  - Synced items (picking up, dropping, equipping, throwing, locks, and `fots-spawner` items), doors, physical floor hatches, elevators, and Host-controlled ship gravity (`0G`, `Ship`, `Earth`, or `/gravity`).

- **Proximity RP Chat (`T`)**
  - Range-based in-character chat: normal speech (22 m), `/w` whisper (6.5 m), `/s` shout (55 m), `/me <action>`, `/do <scene>`, `/roll [max]`, `/coin`, `/gravity`, and `/help`.
  - Room-wide out-of-character chat: `/o`, `/ooc`, `(<text>)`, or `((<text>))`.
  - Automatic `/me` narration when players interact with each other, gag-garbled speech, and floating speech bubbles above other players.

## Hosting Your Own Relay Server (`relay/`)

If you want to host your own private Room Browser & Relay server (so friends don't need to port-forward), a lightweight **Bun / Docker** server is included in [`relay/`](relay/).

> **Required for Docker / VPS hosting:** You **must** set both **`FOTS_UDP_PORT`** (matching your `-p <port>:<port>/udp` mapping) and **`RELAY_PUBLIC_HOST`** (your server's public IP or domain). Without both, remote players won't be able to connect.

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

### Run with Bun

```bash
cd relay
bun install
bun run start
```

Then in-game, open **`F9 -> Multiplayer -> Connect -> Advanced`**, enter your server URL (e.g. `http://relay.example.com:7780`), and click **Apply**. See [`relay/README.md`](relay/README.md) for all configuration options.

## Building from Source

Requires Rust (stable, `x86_64-pc-windows-msvc`):

```bash
cargo build --release
# Output: target/release/multiplayer.dll
```

---

*Unofficial project — not affiliated with, endorsed by, or associated with the original creator of Flight of the Swallow.*
