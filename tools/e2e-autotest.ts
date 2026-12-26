#!/usr/bin/env bun
/**
 * Automated Graphical E2E Multiplayer Test Harness for Flight of the Swallow.
 *
 * Launches 2 windowed game instances (Host + Client) side-by-side, coordinates
 * the `FOTS_AUTOTEST` JSONL stage protocol, captures crisp PNG screenshots of
 * both windows (plus side-by-side composites) at every stage via Win32
 * `PrintWindow(PW_RENDERFULLCONTENT)` / `CopyFromScreen`, audits `Player.log`
 * and SDK logs for NREs / `Guid Collision` / VEH crashes, and prints a concise
 * PASS/FAIL summary report.
 *
 * Zero external npm dependencies (uses Bun built-ins + Windows PowerShell/Win32).
 *
 * Usage:
 *   bun run Multiplayer/Tools/e2e-autotest.ts [options]
 *
 * Options:
 *   --interactive          Keep both connected windows open at the end (skip auto-quit)
 *   --timeout <secs>       Overall run timeout in seconds (default: 120)
 *   --port <u16>           UDP listen port (default: 17777)
 *   --save <path>          Host .sav path (default: Mods/data/portable/MyGames/Save/sandbox_minimal.sav)
 *   --width <px>           Per-window width (default: 960)
 *   --height <px>          Per-window height (default: 540)
 *   --dry-run              Validate files, save, and Win32 capture helper without launching the game
 *   --help                 Show help
 */

import * as fs from "node:fs";
import * as path from "node:path";

// ============================================================================
// Constants & Types
// ============================================================================

const GAME_ROOT = "H:\\Games\\FlightOfTheSwallow";
const MODDED_EXE = path.join(GAME_ROOT, "FotS_Modded.exe");
const GAME_EXE = path.join(GAME_ROOT, "Flight of the Swallow.exe");
const MODLOADER_DLL = path.join(GAME_ROOT, "modloader.dll");
const MODS_DIR = path.join(GAME_ROOT, "Mods");
const SDK_LOGS_DIR = path.join(MODS_DIR, "logs", "sdk");
const PORTABLE_PLAYER_LOG = path.join(
  MODS_DIR,
  "data",
  "portable",
  "AppDataLocalLow",
  "MK",
  "Flight of the Swallow",
  "Player.log",
);
const DEFAULT_SAVE = path.join(
  MODS_DIR,
  "data",
  "portable",
  "MyGames",
  "Save",
  "sandbox_minimal.sav",
);
const ARTIFACTS_ROOT = path.join(GAME_ROOT, "Multiplayer", "Tools", "e2e-artifacts");

type Role = "host" | "client";

interface CliOptions {
  interactive: boolean;
  timeoutSecs: number;
  port: number;
  savePath: string;
  width: number;
  height: number;
  dryRun: boolean;
}

interface AutotestEvent {
  ts_ms: number;
  role: Role;
  stage: string;
  status: "ready" | "ok" | "pass" | "fail" | "info";
  pid?: number;
  slot?: number;
  sdk_log?: string;
  message?: string;
  metrics?: Record<string, unknown>;
}

interface StageSpec {
  id: string;
  screenshotTag: string;
  description: string;
  requireHost: boolean;
  requireClient: boolean;
  validate?: (hostEv?: AutotestEvent, clientEv?: AutotestEvent) => string[];
}

interface StageResult {
  id: string;
  description: string;
  passed: boolean;
  durationMs: number;
  hostEvent?: AutotestEvent;
  clientEvent?: AutotestEvent;
  errors: string[];
  screenshots: string[];
}

interface LogAuditIssue {
  file: string;
  pattern: string;
  lineNumber: number;
  excerpt: string;
}

interface FinalReport {
  runId: string;
  startedAt: string;
  finishedAt: string;
  durationMs: number;
  passed: boolean;
  options: CliOptions;
  hostPid?: number;
  clientPid?: number;
  stages: StageResult[];
  logIssues: LogAuditIssue[];
  artifactsDir: string;
}

// ============================================================================
// Stage Definitions & Metric Assertions
// ============================================================================

let stage1LocalPresetApplied = false;

const STAGES: StageSpec[] = [
  {
    id: "boot",
    screenshotTag: "00_boot",
    description: "Host & Client boot, IL2CPP ready, windowed side-by-side",
    requireHost: true,
    requireClient: true,
  },
  {
    id: "stage_1_join_clothes",
    screenshotTag: "01_join_clothes",
    description: "Host load save + host; Client join, clone bind, clothes/restraints, rested breathing, zero T-Pose",
    requireHost: true,
    requireClient: true,
    validate: (h, c) => {
      const errs: string[] = [];
      for (const [label, ev] of [
        ["host", h],
        ["client", c],
      ] as const) {
        const m = ev?.metrics ?? {};
        if (m.local_aoc_alive === false) errs.push(`${label}: local_aoc_alive == false (T-Pose risk)`);
        if (m.remote_clone_alive !== true) errs.push(`${label}: remote_clone_alive != true`);
        if (m.remote_aoc_distinct === false) errs.push(`${label}: remote_aoc_distinct == false (AOC aliasing)`);
        if (m.remote_operable_enabled !== true) {
          errs.push(`${label}: remote_operable_enabled=${String(m.remote_operable_enabled)} (expected true — hover/ActionWheel menu broken!)`);
        }
        if (m.clickables_valid !== true) {
          errs.push(`${label}: clickables_valid=${String(m.clickables_valid)} (expected true — ReferenceCharacter clickables broken!)`);
        }
        if (typeof m.peer_interaction_ops_count !== "number" || m.peer_interaction_ops_count < 1) {
          errs.push(`${label}: peer_interaction_ops_count=${String(m.peer_interaction_ops_count)} (expected > 0 — clone Operable.operations missing!)`);
        }
        if (m.peer_has_operations !== true) {
          errs.push(`${label}: peer_has_operations=${String(m.peer_has_operations)} (expected true — Operable::HasOperations returned false!)`);
        }
        if (typeof m.remote_clone_stamina === "number" && m.remote_clone_stamina < 0.5) {
          errs.push(`${label}: remote_clone_stamina=${m.remote_clone_stamina} (< 0.5, exhausted/fast-breathing bug)`);
        }
        if (typeof m.remote_clone_orgasm === "number" && m.remote_clone_orgasm > 0.05) {
          errs.push(`${label}: remote_clone_orgasm=${m.remote_clone_orgasm} (> 0.05)`);
        }
      }
      const hm = h?.metrics ?? {};
      const cm = c?.metrics ?? {};
      for (const [cloneLabel, cloneM, srcLabel, srcM] of [
        ["host", hm, "client", cm],
        ["client", cm, "host", hm],
      ] as const) {
        if (typeof cloneM.remote_clone_stamina === "number" && typeof srcM.local_stamina === "number") {
          const diff = Math.abs(cloneM.remote_clone_stamina - srcM.local_stamina);
          if (diff > 0.25) {
            errs.push(
              `${cloneLabel}: |remote_clone_stamina (${cloneM.remote_clone_stamina.toFixed(3)}) - ${srcLabel}.local_stamina (${srcM.local_stamina.toFixed(3)})| = ${diff.toFixed(3)} (> 0.25)`
            );
          }
        }
        if (typeof cloneM.remote_clone_pleasure === "number" && typeof srcM.local_pleasure === "number") {
          const diff = Math.abs(cloneM.remote_clone_pleasure - srcM.local_pleasure);
          if (diff > 0.25) {
            errs.push(
              `${cloneLabel}: |remote_clone_pleasure (${cloneM.remote_clone_pleasure.toFixed(3)}) - ${srcLabel}.local_pleasure (${srcM.local_pleasure.toFixed(3)})| = ${diff.toFixed(3)} (> 0.25)`
            );
          }
        }
      }
      if (cm.local_preset_applied === true) {
        stage1LocalPresetApplied = true;
      } else if (cm.local_preset_applied !== undefined) {
        errs.push(`client: local_preset_applied=${String(cm.local_preset_applied)} (expected true — SaveProfile local preset swap failed!)`);
      }
      if (typeof cm.remote_worn_count === "number" && cm.remote_worn_count < 1) {
        errs.push(`client: PeerBody(1) Host remote_worn_count=${cm.remote_worn_count} (Host clothes missing!)`);
      }
      if (typeof cm.local_worn_count === "number" && cm.local_worn_count < 1) {
        errs.push(`client: local_worn_count=${cm.local_worn_count} (Client starter clothes missing!)`);
      }
      if (typeof cm.local_restraint_count === "number" && cm.local_restraint_count > 0) {
        errs.push(`client: local_restraint_count=${cm.local_restraint_count} (Client inherited Host restraints!)`);
      }
      if (typeof hm.remote_worn_count === "number" && hm.remote_worn_count < 1) {
        errs.push(`host: PeerBody(2) Client remote_worn_count=${hm.remote_worn_count} (Client clothes missing on Host!)`);
      }
      if (cm.presets_distinct !== true) {
        errs.push(`client: presets_distinct=${String(cm.presets_distinct)} (local=${String(cm.local_preset)}, remote=${String(cm.remote_preset)} — identical twin join bug!)`);
      }
      if (hm.presets_distinct !== true) {
        errs.push(`host: presets_distinct=${String(hm.presets_distinct)} (local=${String(hm.local_preset)}, remote=${String(hm.remote_preset)} — identical twin join bug!)`);
      }
      if (cm.peer_detected_operable !== true) {
        errs.push(`client: peer_detected_operable=${String(cm.peer_detected_operable)} (expected true — Character::DetectOperables did not resolve clone_char as operableOfInterest!)`);
      }
      return errs;
    },
  },
  {
    id: "stage_2_spawner_open",
    screenshotTag: "02a_spawner_grid_and_chat",
    description: "Cyrillic chat sent + F9 Spawner 4-column card grid open (zero DX11 SRV crash)",
    requireHost: true,
    requireClient: true,
    validate: (h, c) => {
      const errs: string[] = [];
      for (const [label, ev] of [
        ["host", h],
        ["client", c],
      ] as const) {
        const m = ev?.metrics ?? {};
        if (m.overlay_visible !== true) errs.push(`${label}: overlay_visible != true`);
        if (typeof m.spawner_catalog_count === "number" && m.spawner_catalog_count <= 24) {
          errs.push(`${label}: spawner_catalog_count=${m.spawner_catalog_count} (expected > 24)`);
        }
      }
      return errs;
    },
  },
  {
    id: "stage_2_spawner_chat_movement",
    screenshotTag: "02b_after_f9_close",
    description: "Cyrillic chat received + F9 closed + cursor hidden & Character movement actions restored",
    requireHost: true,
    requireClient: true,
    validate: (h, c) => {
      const errs: string[] = [];
      for (const [label, ev] of [
        ["host", h],
        ["client", c],
      ] as const) {
        const m = ev?.metrics ?? {};
        if (m.cyrillic_received !== true) errs.push(`${label}: cyrillic_received != true`);
        if (m.cursor_visible_after_close !== false) {
          errs.push(`${label}: cursor_visible_after_close != false (Bug #1A cursor stuck)`);
        }
        if (m.character_actions_enabled !== true) {
          errs.push(`${label}: character_actions_enabled != true (Bug #1A movement locked)`);
        }
      }
      return errs;
    },
  },
  {
    id: "stage_3_restraint_applied",
    screenshotTag: "03a_restraint_attached",
    description: "Spawned handcuffs stored in inventory, then attached & locked onto remote PeerBody",
    requireHost: true,
    requireClient: true,
    validate: (h, c) => {
      const errs: string[] = [];
      const hm = h?.metrics ?? {};
      const cm = c?.metrics ?? {};
      if (hm.inventory_store_ok !== true) errs.push("host: inventory_store_ok != true");
      if (hm.restraint_attached !== true) errs.push("host: restraint_attached != true");
      if (cm.restraint_attached !== true) errs.push("client: restraint_attached != true (PeerBody sync failed)");
      if (cm.restraint_locked !== true) errs.push("client: restraint_locked != true (ItemLockSync failed)");
      if (typeof cm.restraint_security === "number" && cm.restraint_security <= 0) {
        errs.push(`client: restraint_security=${cm.restraint_security} (ItemSecuritySync failed)`);
      }
      return errs;
    },
  },
  {
    id: "stage_3_inventory_and_restraint",
    screenshotTag: "03b_restraint_released",
    description: "Restraint unlocked & removed cleanly on both Host and Client",
    requireHost: true,
    requireClient: true,
    validate: (h, c) => {
      const errs: string[] = [];
      if (h?.metrics?.restraint_removed !== true) errs.push("host: restraint_removed != true");
      if (c?.metrics?.restraint_removed !== true) errs.push("client: restraint_removed != true");
      return errs;
    },
  },
  {
    id: "stage_4_ragdoll_active",
    screenshotTag: "04a_ragdoll_active",
    description: "Host enters RagdollAlive (control_mode=1); Client sees remote clone ragdoll on the floor",
    requireHost: true,
    requireClient: true,
    validate: (h, c) => {
      const errs: string[] = [];
      if (h?.metrics?.local_control_mode !== 1) {
        errs.push(`host: local_control_mode=${h?.metrics?.local_control_mode} (expected 1)`);
      }
      if (c?.metrics?.remote_control_mode !== 1) {
        errs.push(`client: remote_control_mode=${c?.metrics?.remote_control_mode} (expected 1)`);
      }
      if (c?.metrics?.ragdoll_pose_received !== true) {
        errs.push(`client: ragdoll_pose_received=${String(c?.metrics?.ragdoll_pose_received)} (expected true — 16-bone PlayerRagdollPose not received!)`);
      }
      const yDelta = c?.metrics?.ragdoll_y_delta;
      if (typeof yDelta !== "number" || !Number.isFinite(yDelta)) {
        errs.push(`client: missing/non-finite ragdoll_y_delta (${String(yDelta)})`);
      } else if (yDelta > 0.6) {
        errs.push(`client: ragdoll_y_delta=${yDelta.toFixed(3)}m (> 0.6m ceiling-float regression!)`);
      }
      const hipsHeight = c?.metrics?.remote_hips_height_m;
      if (hipsHeight !== undefined) {
        if (typeof hipsHeight !== "number" || !Number.isFinite(hipsHeight)) {
          errs.push(`client: non-finite remote_hips_height_m (${String(hipsHeight)})`);
        } else if (hipsHeight > 1.35) {
          errs.push(`client: remote_hips_height_m=${hipsHeight.toFixed(3)}m (> 1.35m double-hip ceiling-float regression!)`);
        }
      }
      return errs;
    },
  },
  {
    id: "stage_4_ragdoll_and_vitals",
    screenshotTag: "04b_ragdoll_recovered",
    description: "Host recovers to Animated (control_mode=0); both dump CharacterModel vitals",
    requireHost: true,
    requireClient: true,
    validate: (h, c) => {
      const errs: string[] = [];
      if (h?.metrics?.local_control_mode !== 0) {
        errs.push(`host: local_control_mode=${h?.metrics?.local_control_mode} (expected 0 after recovery)`);
      }
      if (c?.metrics?.remote_control_mode !== 0) {
        errs.push(`client: remote_control_mode=${c?.metrics?.remote_control_mode} (expected 0 after recovery)`);
      }
      for (const [label, ev] of [
        ["host", h],
        ["client", c],
      ] as const) {
        const m = ev?.metrics ?? {};
        if (!m.local_vitals || !m.clone_vitals) {
          errs.push(`${label}: missing local_vitals or clone_vitals dump`);
        }
      }
      const hm = h?.metrics ?? {};
      const cm = c?.metrics ?? {};
      if (cm.shift_arms_synced !== true) {
        errs.push(`client: shift_arms_synced=${String(cm.shift_arms_synced)} (remote_override_arms_weight=${String(cm.remote_override_arms_weight)} — Shift OverrideArms layer sync failed!)`);
      }
      const armsW = cm.remote_override_arms_weight;
      if (typeof armsW !== "number" || !Number.isFinite(armsW) || armsW <= 0.5) {
        errs.push(`client: remote_override_arms_weight=${String(armsW)} (expected > 0.5 during Shift standing limb control!)`);
      }
      if (hm.push_sent !== true) {
        errs.push(`host: push_sent=${String(hm.push_sent)} (expected true — PeerActionKind::Push not sent!)`);
      }
      if (hm.help_up_sent !== true) {
        errs.push(`host: help_up_sent=${String(hm.help_up_sent)} (expected true — PeerActionKind::HelpStandUp not sent!)`);
      }
      if (cm.pushed_into_ragdoll !== true) {
        errs.push(`client: pushed_into_ragdoll=${String(cm.pushed_into_ragdoll)} (expected true — PeerActionKind::Push did not knock Client into ragdoll!)`);
      }
      if (cm.helped_stand_up !== true) {
        errs.push(`client: helped_stand_up=${String(cm.helped_stand_up)} (expected true — PeerActionKind::HelpStandUp did not stand Client back up!)`);
      }
      return errs;
    },
  },
  {
    id: "stage_5_vitals_and_reactions",
    screenshotTag: "05_vitals_and_reactions",
    description: "Host mutates stamina/sweat + triggers body expression, speech & action anim; Client verifies synced vitals, expression, speech, action anim & live preset swap",
    requireHost: true,
    requireClient: true,
    validate: (h, c) => {
      const errs: string[] = [];
      const hm = h?.metrics ?? {};
      const cm = c?.metrics ?? {};
      if (hm.expression_sent !== true) errs.push(`host: expression_sent=${String(hm.expression_sent)} (expected true)`);
      if (hm.speech_sent !== true) errs.push(`host: speech_sent=${String(hm.speech_sent)} (expected true)`);
      if (cm.vitals_synced !== true) errs.push(`client: vitals_synced=${String(cm.vitals_synced)} (expected true)`);
      const stamina = cm.clone_stamina;
      if (typeof stamina !== "number" || !Number.isFinite(stamina) || stamina < 0.25 || stamina > 0.45) {
        errs.push(`client: clone_stamina=${String(stamina)} (expected 0.25..0.45)`);
      }
      const sweat = cm.clone_sweat;
      if (typeof sweat !== "number" || !Number.isFinite(sweat) || sweat < 0.55 || sweat > 0.75) {
        errs.push(`client: clone_sweat=${String(sweat)} (expected 0.55..0.75)`);
      }
      if (cm.expression_received !== true) {
        errs.push(`client: expression_received=${String(cm.expression_received)} (expected true)`);
      }
      if (cm.speech_received !== true) {
        errs.push(`client: speech_received=${String(cm.speech_received)} (expected true)`);
      }
      if (cm.anim_event_received !== true) {
        errs.push(`client: anim_event_received=${String(cm.anim_event_received)} (expected true — Ch1 CharacterAnimEvent one-shot/action sync failed!)`);
      }
      if (!stage1LocalPresetApplied && cm.local_preset_applied !== true) {
        errs.push(`client: local_preset_applied=${String(cm.local_preset_applied)} (expected true in stage_1 or stage_5 — live SaveProfile local preset swap failed!)`);
      }
      if (cm.local_sandy_restored !== true) {
        errs.push(`client: local_sandy_restored=${String(cm.local_sandy_restored)} (local_sandy_template=${String(cm.local_sandy_template)} — live switch back to Sandy failed!)`);
      }
      if (hm.remote_sandy_synced !== true) {
        errs.push(`host: remote_sandy_synced=${String(hm.remote_sandy_synced)} (remote_client_template=${String(hm.remote_client_template)} — remote clone failed to switch back to Sandy!)`);
      }
      return errs;
    },
  },
];

// ============================================================================
// CLI Parsing
// ============================================================================

function parseArgs(argv: string[]): CliOptions {
  const opts: CliOptions = {
    interactive: false,
    timeoutSecs: 120,
    port: 17777,
    savePath: DEFAULT_SAVE,
    width: 960,
    height: 540,
    dryRun: false,
  };

  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    switch (arg) {
      case "--interactive":
        opts.interactive = true;
        break;
      case "--dry-run":
        opts.dryRun = true;
        break;
      case "--timeout":
        opts.timeoutSecs = Math.max(30, parseInt(argv[++i] ?? "120", 10) || 120);
        break;
      case "--port":
        opts.port = parseInt(argv[++i] ?? "17777", 10) || 17777;
        break;
      case "--save":
        opts.savePath = path.resolve(argv[++i] ?? DEFAULT_SAVE);
        break;
      case "--width":
        opts.width = Math.max(640, parseInt(argv[++i] ?? "960", 10) || 960);
        break;
      case "--height":
        opts.height = Math.max(360, parseInt(argv[++i] ?? "540", 10) || 540);
        break;
      case "--help":
      case "-h":
        console.log(`Usage: bun run e2e-autotest.ts [options]
  --interactive       Keep both game windows open after tests finish
  --timeout <secs>    Overall timeout in seconds (default: 120)
  --port <u16>        UDP port for Host/Client (default: 17777)
  --save <path>       Host save file (default: ${DEFAULT_SAVE})
  --width <px>        Per-window width (default: 960)
  --height <px>       Per-window height (default: 540)
  --dry-run           Verify setup & Win32 helper without launching game`);
        process.exit(0);
      default:
        console.error(`Unknown argument: ${arg}`);
        process.exit(2);
    }
  }
  return opts;
}

// ============================================================================
// Embedded PowerShell + Win32 P/Invoke Helper (Window Arrange & PNG Capture)
// ============================================================================

const WIN32_CSHARP = `
using System;
using System.Drawing;
using System.Drawing.Imaging;
using System.Runtime.InteropServices;

public static class FotsWin32 {
    [StructLayout(LayoutKind.Sequential)]
    public struct RECT { public int Left, Top, Right, Bottom; }

    public delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);

    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumWindowsProc cb, IntPtr lParam);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint pid);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT rect);
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr hWnd, IntPtr insertAfter, int x, int y, int cx, int cy, uint flags);
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr hWnd, int cmd);
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr hWnd, IntPtr hdcBlt, uint flags);
    [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();

    public static IntPtr FindMainWindow(uint targetPid) {
        IntPtr found = IntPtr.Zero;
        int bestArea = -1;
        EnumWindows((hWnd, lParam) => {
            uint pid;
            GetWindowThreadProcessId(hWnd, out pid);
            if (pid != targetPid || !IsWindowVisible(hWnd)) return true;
            RECT r;
            if (!GetWindowRect(hWnd, out r)) return true;
            int w = r.Right - r.Left;
            int h = r.Bottom - r.Top;
            if (w < 200 || h < 150) return true;
            int area = w * h;
            if (area > bestArea) {
                bestArea = area;
                found = hWnd;
            }
            return true;
        }, IntPtr.Zero);
        return found;
    }

    public static bool ArrangeWindow(uint pid, int x, int y, int w, int h) {
        SetProcessDPIAware();
        IntPtr hwnd = FindMainWindow(pid);
        if (hwnd == IntPtr.Zero) return false;
        ShowWindow(hwnd, 9); // SW_RESTORE
        const uint SWP_NOACTIVATE = 0x0010;
        const uint SWP_SHOWWINDOW = 0x0040;
        // Bring side-by-side game windows to top of Z-order without stealing focus
        // so both PrintWindow and CopyFromScreen fallback capture unobscured frames.
        return SetWindowPos(hwnd, IntPtr.Zero, x, y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
    }

    private static bool IsMostlyBlack(Bitmap bmp) {
        int stepX = Math.Max(1, bmp.Width / 24);
        int stepY = Math.Max(1, bmp.Height / 24);
        int nonBlack = 0;
        for (int y = 0; y < bmp.Height; y += stepY) {
            for (int x = 0; x < bmp.Width; x += stepX) {
                Color c = bmp.GetPixel(x, y);
                if (c.R > 6 || c.G > 6 || c.B > 6) nonBlack++;
            }
        }
        return nonBlack < 5;
    }

    public static string CaptureWindow(uint pid, string outPath) {
        SetProcessDPIAware();
        IntPtr hwnd = FindMainWindow(pid);
        if (hwnd == IntPtr.Zero) return "NO_WINDOW";
        RECT r;
        if (!GetWindowRect(hwnd, out r)) return "NO_RECT";
        int w = Math.Max(1, r.Right - r.Left);
        int h = Math.Max(1, r.Bottom - r.Top);

        using (Bitmap bmp = new Bitmap(w, h, PixelFormat.Format32bppArgb)) {
            bool ok = false;
            using (Graphics g = Graphics.FromImage(bmp)) {
                IntPtr hdc = g.GetHdc();
                try {
                    ok = PrintWindow(hwnd, hdc, 2); // PW_RENDERFULLCONTENT = 2
                } finally {
                    g.ReleaseHdc(hdc);
                }
            }
            string method = "PrintWindow";
            if (!ok || IsMostlyBlack(bmp)) {
                using (Graphics g = Graphics.FromImage(bmp)) {
                    g.CopyFromScreen(r.Left, r.Top, 0, 0, new Size(w, h), CopyPixelOperation.SourceCopy);
                }
                method = "CopyFromScreen";
            }
            bmp.Save(outPath, ImageFormat.Png);
            return method + ":" + w + "x" + h;
        }
    }

    public static void CombineSideBySide(string leftPath, string rightPath, string outPath, string bannerText) {
        using (Bitmap left = new Bitmap(leftPath))
        using (Bitmap right = new Bitmap(rightPath)) {
            int headerH = 28;
            int totalW = left.Width + right.Width + 6;
            int totalH = Math.Max(left.Height, right.Height) + headerH;
            using (Bitmap dst = new Bitmap(totalW, totalH, PixelFormat.Format32bppArgb))
            using (Graphics g = Graphics.FromImage(dst)) {
                g.Clear(Color.FromArgb(18, 20, 26));
                using (Font font = new Font("Segoe UI", 11, FontStyle.Bold))
                using (Brush hostBrush = new SolidBrush(Color.FromArgb(120, 210, 255)))
                using (Brush clientBrush = new SolidBrush(Color.FromArgb(150, 240, 170)))
                using (Brush titleBrush = new SolidBrush(Color.FromArgb(225, 228, 236)))
                using (StringFormat leftFmt = new StringFormat { Alignment = StringAlignment.Near, LineAlignment = StringAlignment.Center })
                using (StringFormat centerFmt = new StringFormat { Alignment = StringAlignment.Center, LineAlignment = StringAlignment.Center })
                using (StringFormat rightFmt = new StringFormat { Alignment = StringAlignment.Far, LineAlignment = StringAlignment.Center }) {
                    RectangleF headerRect = new RectangleF(10, 0, totalW - 20, headerH);
                    g.DrawString("HOST (Slot 1)", font, hostBrush, headerRect, leftFmt);
                    g.DrawString(bannerText, font, titleBrush, headerRect, centerFmt);
                    g.DrawString("CLIENT (Slot 2)", font, clientBrush, headerRect, rightFmt);
                }
                g.DrawImage(left, 0, headerH);
                g.DrawImage(right, left.Width + 6, headerH);
                dst.Save(outPath, ImageFormat.Png);
            }
        }
    }

    public static string SelfTest(string tmpDir) {
        string p1 = System.IO.Path.Combine(tmpDir, "_selftest_l.png");
        string p2 = System.IO.Path.Combine(tmpDir, "_selftest_r.png");
        string p3 = System.IO.Path.Combine(tmpDir, "_selftest_c.png");
        try {
            using (Bitmap b = new Bitmap(64, 48, PixelFormat.Format32bppArgb))
            using (Graphics g = Graphics.FromImage(b)) {
                g.Clear(Color.FromArgb(40, 80, 140));
                b.Save(p1, ImageFormat.Png);
                g.Clear(Color.FromArgb(40, 140, 80));
                b.Save(p2, ImageFormat.Png);
            }
            CombineSideBySide(p1, p2, p3, "selftest");
            long len = new System.IO.FileInfo(p3).Length;
            return len > 100 ? ("SELFTEST_OK:" + len) : ("SELFTEST_TINY:" + len);
        } finally {
            try { if (System.IO.File.Exists(p1)) System.IO.File.Delete(p1); } catch {}
            try { if (System.IO.File.Exists(p2)) System.IO.File.Delete(p2); } catch {}
            try { if (System.IO.File.Exists(p3)) System.IO.File.Delete(p3); } catch {}
        }
    }
}
`;

async function runPowerShell(script: string): Promise<{ code: number; stdout: string; stderr: string }> {
  // Use built-in Windows PowerShell 5.1 (powershell.exe) with -STA so System.Drawing
  // (GDI+ Bitmap / Graphics / PrintWindow / CopyFromScreen) is natively available
  // without .NET Core System.Drawing.Common assembly-forwarding failures.
  const wrapped = `$ErrorActionPreference = 'Stop'\n${script}`;
  const proc = Bun.spawn(
    ["powershell.exe", "-NoProfile", "-NonInteractive", "-STA", "-Command", wrapped],
    {
      stdout: "pipe",
      stderr: "pipe",
    },
  );
  const [stdout, stderr, code] = await Promise.all([
    new Response(proc.stdout).text(),
    new Response(proc.stderr).text(),
    proc.exited,
  ]);
  return { code, stdout: stdout.trim(), stderr: stderr.trim() };
}

function escapePsSingle(s: string): string {
  return s.replace(/'/g, "''");
}

async function listGamePids(): Promise<number[]> {
  const res = await runPowerShell(
    `(Get-Process -Name 'Flight of the Swallow' -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Id) -join ','`,
  );
  if (!res.stdout) return [];
  return res.stdout
    .split(",")
    .map((s) => parseInt(s.trim(), 10))
    .filter((n) => Number.isFinite(n) && n > 0);
}

async function killPids(pids: number[]): Promise<void> {
  const live = pids.filter((p) => p > 0);
  if (live.length === 0) return;
  await runPowerShell(
    `foreach ($p in @(${live.join(",")})) { Stop-Process -Id $p -Force -ErrorAction SilentlyContinue }`,
  );
}

async function arrangeWindows(
  hostPid: number | undefined,
  clientPid: number | undefined,
  width: number,
  height: number,
): Promise<void> {
  const calls: string[] = [];
  if (hostPid) calls.push(`[void][FotsWin32]::ArrangeWindow(${hostPid}, 0, 0, ${width}, ${height})`);
  if (clientPid) calls.push(`[void][FotsWin32]::ArrangeWindow(${clientPid}, ${width}, 0, ${width}, ${height})`);
  if (calls.length === 0) return;
  const ps = `
Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @'
${WIN32_CSHARP}
'@
${calls.join("\n")}
`;
  await runPowerShell(ps);
}

async function captureStageScreenshots(
  runDir: string,
  tag: string,
  hostPid: number | undefined,
  clientPid: number | undefined,
  width: number,
  height: number,
): Promise<string[]> {
  const hostPng = path.join(runDir, `${tag}_host.png`);
  const clientPng = path.join(runDir, `${tag}_client.png`);
  const combinedPng = path.join(runDir, `${tag}_combined.png`);

  const lines: string[] = [];
  if (hostPid) {
    lines.push(`[void][FotsWin32]::ArrangeWindow(${hostPid}, 0, 0, ${width}, ${height})`);
  }
  if (clientPid) {
    lines.push(`[void][FotsWin32]::ArrangeWindow(${clientPid}, ${width}, 0, ${width}, ${height})`);
  }
  const settleMs = tag.includes("spawner") ? 450 : 250;
  lines.push(`Start-Sleep -Milliseconds ${settleMs}`);
  if (hostPid) {
    lines.push(`$hRes = [FotsWin32]::CaptureWindow(${hostPid}, '${escapePsSingle(hostPng)}')`);
    lines.push(`Write-Output "HOST=$hRes"`);
  }
  if (clientPid) {
    lines.push(`$cRes = [FotsWin32]::CaptureWindow(${clientPid}, '${escapePsSingle(clientPng)}')`);
    lines.push(`Write-Output "CLIENT=$cRes"`);
  }
  if (hostPid && clientPid) {
    lines.push(
      `if ((Test-Path '${escapePsSingle(hostPng)}') -and (Test-Path '${escapePsSingle(clientPng)}')) { [FotsWin32]::CombineSideBySide('${escapePsSingle(hostPng)}', '${escapePsSingle(clientPng)}', '${escapePsSingle(combinedPng)}', '${escapePsSingle(tag)}'); Write-Output "COMBINED=OK" }`,
    );
  }

  const ps = `
Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @'
${WIN32_CSHARP}
'@
${lines.join("\n")}
`;
  const res = await runPowerShell(ps);
  const diag = res.stdout.replace(/\r?\n/g, " | ");
  if (res.code !== 0 || res.stderr) {
    console.warn(`  [screenshot] ${tag} rc=${res.code} out=[${diag}] err=[${res.stderr.slice(0, 300)}]`);
  } else if (diag) {
    console.log(`  [screenshot] ${tag}: ${diag}`);
  }

  const captured: string[] = [];
  for (const p of [hostPng, clientPng, combinedPng]) {
    if (fs.existsSync(p) && fs.statSync(p).size > 0) {
      captured.push(p);
    }
  }
  return captured;
}

// ============================================================================
// JSONL Event Reader & Barrier Signaling
// ============================================================================

function readJsonlEvents(filePath: string): AutotestEvent[] {
  if (!fs.existsSync(filePath)) return [];
  const raw = fs.readFileSync(filePath, "utf8");
  const out: AutotestEvent[] = [];
  for (const line of raw.split(/\r?\n/)) {
    const trimmed = line.trim();
    if (!trimmed) continue;
    try {
      const parsed = JSON.parse(trimmed) as AutotestEvent;
      if (parsed && typeof parsed.stage === "string") {
        out.push(parsed);
      }
    } catch {
      // Partial line currently being flushed; ignore until next poll.
    }
  }
  return out;
}

function findStageEvent(events: AutotestEvent[], stageId: string): AutotestEvent | undefined {
  for (let i = events.length - 1; i >= 0; i--) {
    if (events[i].stage === stageId) return events[i];
  }
  return undefined;
}

function writeAckFlag(runDir: string, stageId: string): void {
  const flagPath = path.join(runDir, `ack_${stageId}.flag`);
  fs.writeFileSync(flagPath, `${Date.now()}\n`, "utf8");
}

// ============================================================================
// Process Launchers
// ============================================================================

async function launchGameInstance(
  role: Role,
  runDir: string,
  opts: CliOptions,
  knownPids: Set<number>,
): Promise<number | undefined> {
  const x = role === "host" ? 0 : opts.width;
  const playerLog = path.join(runDir, `player_${role}.log`);
  const unityArgs = [
    "-screen-fullscreen",
    "0",
    "-screen-width",
    String(opts.width),
    "-screen-height",
    String(opts.height),
    "-popupwindow",
    "-logFile",
    `"${playerLog}"`,
  ].join(" ");

  const env: Record<string, string> = {
    ...(process.env as Record<string, string>),
    FOTS_NO_MIGRATION_UI: "1",
    FOTS_UNITY_ARGS: unityArgs,
    FOTS_AUTOTEST: "1",
    FOTS_AUTOTEST_ROLE: role,
    FOTS_AUTOTEST_DIR: runDir,
    FOTS_AUTOTEST_PORT: String(opts.port),
    FOTS_AUTOTEST_SAVE: opts.savePath,
    FOTS_AUTOTEST_WINDOW: `${x},0,${opts.width},${opts.height}`,
    FOTS_AUTOTEST_INTERACTIVE: opts.interactive ? "1" : "0",
  };

  console.log(`[launch] Starting ${role.toUpperCase()} via ${MODDED_EXE} (window=${x},0,${opts.width}x${opts.height})...`);
  const launcher = Bun.spawn([MODDED_EXE], {
    cwd: GAME_ROOT,
    env,
    stdout: "pipe",
    stderr: "pipe",
  });
  const exitCode = await launcher.exited;
  const stdOut = await new Response(launcher.stdout).text();
  if (exitCode !== 0) {
    const errOut = await new Response(launcher.stderr).text();
    throw new Error(`FotS_Modded.exe failed for ${role} (exit=${exitCode}): ${errOut.trim() || stdOut.trim()}`);
  }

  // Fast path: FotS_Modded.exe prints "Resumed game process (pid=<N>)" directly to stdout.
  const pidMatch = stdOut.match(/pid=(\d+)/);
  if (pidMatch) {
    const pid = parseInt(pidMatch[1], 10);
    if (Number.isFinite(pid) && pid > 0) {
      knownPids.add(pid);
      console.log(`[launch] ${role.toUpperCase()} game process detected from launcher stdout: PID=${pid}`);
      return pid;
    }
  }

  // Fallback: wait up to 10s for the newly spawned "Flight of the Swallow.exe" PID to appear.
  const deadline = Date.now() + 10_000;
  while (Date.now() < deadline) {
    const pids = await listGamePids();
    for (const pid of pids) {
      if (!knownPids.has(pid)) {
        knownPids.add(pid);
        console.log(`[launch] ${role.toUpperCase()} game process detected: PID=${pid}`);
        return pid;
      }
    }
    await Bun.sleep(250);
  }
  return undefined;
}

// ============================================================================
// Log Auditing
// ============================================================================

const FATAL_LOG_PATTERNS: Array<{ name: string; regex: RegExp }> = [
  { name: "NullReferenceException", regex: /NullReferenceException/i },
  { name: "Guid Collision", regex: /Guid Collision Detected/i },
  { name: "VEH / Crash", regex: /\b(ACCESS_VIOLATION|VEH caught|Crash!!!|Fatal error|panicked at)\b/i },
  { name: "PuppetMaster NRE", regex: /PuppetMaster.*(NullReference|error|failed)/i },
];

function auditLogFile(filePath: string): LogAuditIssue[] {
  if (!fs.existsSync(filePath)) return [];
  const lines = fs.readFileSync(filePath, "utf8").split(/\r?\n/);
  const issues: LogAuditIssue[] = [];
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    for (const pat of FATAL_LOG_PATTERNS) {
      if (pat.regex.test(line)) {
        issues.push({
          file: path.basename(filePath),
          pattern: pat.name,
          lineNumber: i + 1,
          excerpt: line.trim().slice(0, 220),
        });
        break;
      }
    }
    if (issues.length >= 40) break;
  }
  return issues;
}

function copyIfExists(src: string | undefined, dst: string): string | undefined {
  if (!src || !fs.existsSync(src)) return undefined;
  try {
    fs.copyFileSync(src, dst);
    return dst;
  } catch {
    return undefined;
  }
}

// ============================================================================
// Preflight & Dry-Run
// ============================================================================

function runPreflight(opts: CliOptions): string[] {
  const missing: string[] = [];
  for (const p of [
    MODDED_EXE,
    GAME_EXE,
    MODLOADER_DLL,
    path.join(MODS_DIR, "multiplayer.dll"),
    path.join(MODS_DIR, "spawner.dll"),
    path.join(MODS_DIR, "portable.dll"),
    opts.savePath,
  ]) {
    if (!fs.existsSync(p)) missing.push(p);
  }
  return missing;
}

async function verifyWin32HelperCompiles(): Promise<void> {
  const tmpDir = process.env.TEMP || process.env.TMP || "C:\\Windows\\Temp";
  const ps = `
Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @'
${WIN32_CSHARP}
'@
$res = [FotsWin32]::SelfTest('${escapePsSingle(tmpDir)}')
Write-Output "WIN32_OK:$res"
`;
  const res = await runPowerShell(ps);
  if (res.code !== 0 || !res.stdout.includes("WIN32_OK:SELFTEST_OK:")) {
    throw new Error(
      `Win32 P/Invoke helper verification failed (rc=${res.code}): stdout=[${res.stdout}] stderr=[${res.stderr}]`,
    );
  }
}

// ============================================================================
// Main Orchestrator
// ============================================================================

async function main(): Promise<void> {
  const opts = parseArgs(process.argv.slice(2));
  const startedAt = new Date();
  const runId = startedAt
    .toISOString()
    .replace(/[-:]/g, "")
    .replace("T", "_")
    .slice(0, 15);
  const runDir = path.join(ARTIFACTS_ROOT, runId);

  console.log(`=== FotS Graphical E2E Multiplayer Autotest (${runId}) ===`);
  console.log(`Save: ${opts.savePath}`);
  console.log(`Port: ${opts.port} | Window: ${opts.width}x${opts.height} | Timeout: ${opts.timeoutSecs}s | Interactive: ${opts.interactive}`);

  const missing = runPreflight(opts);
  if (missing.length > 0) {
    console.error("Preflight FAILED — missing required files:");
    for (const m of missing) console.error(`  - ${m}`);
    process.exit(1);
  }
  console.log("[preflight] All game binaries, Mods DLLs, and save file verified.");

  await verifyWin32HelperCompiles();
  console.log("[preflight] Win32 PrintWindow/CopyFromScreen C# helper compiled OK.");

  if (opts.dryRun) {
    console.log(`[dry-run] Would write artifacts to: ${runDir}`);
    console.log(`[dry-run] Stages (${STAGES.length}): ${STAGES.map((s) => s.id).join(" -> ")}`);
    console.log("[dry-run] PASS");
    return;
  }

  fs.mkdirSync(runDir, { recursive: true });
  const hostEventsPath = path.join(runDir, "events_host.jsonl");
  const clientEventsPath = path.join(runDir, "events_client.jsonl");

  const existingPids = new Set(await listGamePids());
  if (existingPids.size > 0) {
    console.warn(`[warn] Pre-existing Flight of the Swallow.exe PIDs detected: ${[...existingPids].join(", ")}`);
  }

  let hostPid: number | undefined;
  let clientPid: number | undefined;
  let hostSdkLog: string | undefined;
  let clientSdkLog: string | undefined;
  const stageResults: StageResult[] = [];
  let fatalAbortError: string | undefined;

  const cleanup = async (reason: string) => {
    if (opts.interactive) {
      console.log(`[cleanup] --interactive enabled; leaving Host (PID=${hostPid ?? "?"}) & Client (PID=${clientPid ?? "?"}) running.`);
      return;
    }
    const toStop = [hostPid, clientPid].filter((p): p is number => typeof p === "number" && p > 0);
    if (toStop.length > 0) {
      console.log(`[cleanup] Stopping test game processes (${reason}): ${toStop.join(", ")}`);
      await killPids(toStop);
    }
  };

  process.on("SIGINT", async () => {
    await cleanup("SIGINT");
    process.exit(130);
  });

  const overallDeadline = Date.now() + opts.timeoutSecs * 1000;

  try {
    // 1. Launch Host first so it claims Slot 1 (latest.log), then Client for Slot 2 (latest-2.log).
    hostPid = await launchGameInstance("host", runDir, opts, existingPids);
    await Bun.sleep(2500);
    clientPid = await launchGameInstance("client", runDir, opts, existingPids);

    // 2. Drive stages sequentially, snapping PNGs at every stage barrier.
    for (const spec of STAGES) {
      const stageStart = Date.now();
      console.log(`\n[stage] Waiting for '${spec.id}' — ${spec.description}`);

      let hostEv: AutotestEvent | undefined;
      let clientEv: AutotestEvent | undefined;
      let timedOut = false;

      while (true) {
        const hEvents = readJsonlEvents(hostEventsPath);
        const cEvents = readJsonlEvents(clientEventsPath);

        // Pick up PIDs & exact SDK log paths reported by boot events.
        const hBoot = findStageEvent(hEvents, "boot");
        if (hBoot?.pid) hostPid = hBoot.pid;
        if (hBoot?.sdk_log) hostSdkLog = hBoot.sdk_log;
        const cBoot = findStageEvent(cEvents, "boot");
        if (cBoot?.pid) clientPid = cBoot.pid;
        if (cBoot?.sdk_log) clientSdkLog = cBoot.sdk_log;

        hostEv = findStageEvent(hEvents, spec.id);
        clientEv = findStageEvent(cEvents, spec.id);

        const hostDone = !spec.requireHost || hostEv !== undefined;
        const clientDone = !spec.requireClient || clientEv !== undefined;
        if (hostDone && clientDone) break;

        if (Date.now() > overallDeadline) {
          timedOut = true;
          break;
        }
        await Bun.sleep(250);
      }

      // Arrange & capture PNGs even on timeout/fail so failures are visually debuggable!
      await arrangeWindows(hostPid, clientPid, opts.width, opts.height);
      const screenshots = await captureStageScreenshots(
        runDir,
        spec.screenshotTag,
        hostPid,
        clientPid,
        opts.width,
        opts.height,
      );

      // Release in-game barrier so instances can proceed to the next stage.
      writeAckFlag(runDir, spec.id);

      const errors: string[] = [];
      if (timedOut) {
        errors.push(
          `Timed out waiting for '${spec.id}' (host=${hostEv ? hostEv.status : "MISSING"}, client=${clientEv ? clientEv.status : "MISSING"})`,
        );
      }
      if (hostEv?.status === "fail") {
        errors.push(`host reported fail: ${hostEv.message ?? JSON.stringify(hostEv.metrics ?? {})}`);
      }
      if (clientEv?.status === "fail") {
        errors.push(`client reported fail: ${clientEv.message ?? JSON.stringify(clientEv.metrics ?? {})}`);
      }
      if (!timedOut && spec.validate) {
        errors.push(...spec.validate(hostEv, clientEv));
      }

      const passed = errors.length === 0;
      const durationMs = Date.now() - stageStart;
      stageResults.push({
        id: spec.id,
        description: spec.description,
        passed,
        durationMs,
        hostEvent: hostEv,
        clientEvent: clientEv,
        errors,
        screenshots,
      });

      const statusLabel = passed ? "PASS" : "FAIL";
      console.log(`  => [${statusLabel}] ${spec.id} (${(durationMs / 1000).toFixed(1)}s, screenshots=${screenshots.length})`);
      for (const err of errors) console.error(`     ! ${err}`);

      if (timedOut) {
        fatalAbortError = `Run aborted after timeout on stage '${spec.id}'`;
        break;
      }
    }

    // 3. Wait briefly for graceful Application::Quit unless --interactive.
    if (!opts.interactive && !fatalAbortError) {
      const quitDeadline = Date.now() + 8_000;
      while (Date.now() < quitDeadline) {
        const live = await listGamePids();
        const stillUp = [hostPid, clientPid].some((p) => p && live.includes(p));
        if (!stillUp) break;
        await Bun.sleep(300);
      }
    }
  } catch (err) {
    fatalAbortError = err instanceof Error ? err.message : String(err);
    console.error(`[fatal] ${fatalAbortError}`);
  } finally {
    await cleanup(fatalAbortError ? "error/timeout" : "completed");
  }

  // 4. Snapshot & audit SDK + Unity logs.
  const copiedLogs: string[] = [];
  const defaultHostSdk = path.join(SDK_LOGS_DIR, "latest.log");
  const defaultClientSdk = path.join(SDK_LOGS_DIR, "latest-2.log");
  for (const [src, dstName] of [
    [hostSdkLog ?? defaultHostSdk, "sdk_host.log"],
    [clientSdkLog ?? defaultClientSdk, "sdk_client.log"],
  ] as const) {
    const copied = copyIfExists(src, path.join(runDir, dstName));
    if (copied) copiedLogs.push(copied);
  }
  const perRolePlayerLogs = [
    path.join(runDir, "player_host.log"),
    path.join(runDir, "player_client.log"),
  ].filter((p) => fs.existsSync(p));
  if (perRolePlayerLogs.length > 0) {
    copiedLogs.push(...perRolePlayerLogs);
  } else {
    // Fallback only if sdk-inject did not pass per-role -logFile.
    const copied = copyIfExists(PORTABLE_PLAYER_LOG, path.join(runDir, "player_portable.log"));
    if (copied) copiedLogs.push(copied);
  }

  const logIssues: LogAuditIssue[] = [];
  for (const logPath of copiedLogs) {
    logIssues.push(...auditLogFile(logPath));
  }

  const finishedAt = new Date();
  const allStagesPassed = stageResults.length === STAGES.length && stageResults.every((s) => s.passed);
  const overallPassed = !fatalAbortError && allStagesPassed && logIssues.length === 0;

  const report: FinalReport = {
    runId,
    startedAt: startedAt.toISOString(),
    finishedAt: finishedAt.toISOString(),
    durationMs: finishedAt.getTime() - startedAt.getTime(),
    passed: overallPassed,
    options: opts,
    hostPid,
    clientPid,
    stages: stageResults,
    logIssues,
    artifactsDir: runDir,
  };
  const reportPath = path.join(runDir, "report.json");
  fs.writeFileSync(reportPath, JSON.stringify(report, null, 2), "utf8");

  const allScreenshots = stageResults.flatMap((s) => s.screenshots);
  const combinedScreenshots = allScreenshots.filter((p) => p.endsWith("_combined.png"));

  console.log("\n============================================================");
  console.log(`RESULT: ${overallPassed ? "PASS" : "FAIL"} (${(report.durationMs / 1000).toFixed(1)}s)`);
  console.log(`Artifacts: ${runDir}`);
  console.log(`Stages passed: ${stageResults.filter((s) => s.passed).length}/${STAGES.length}`);
  console.log(`Screenshots captured: ${allScreenshots.length} total (${combinedScreenshots.length} side-by-side composites)`);
  for (const png of combinedScreenshots) {
    console.log(`  [png] ${png}`);
  }
  if (logIssues.length > 0) {
    console.error(`Log audit found ${logIssues.length} critical issue(s):`);
    for (const issue of logIssues.slice(0, 12)) {
      console.error(`  [${issue.file}:${issue.lineNumber}] (${issue.pattern}) ${issue.excerpt}`);
    }
  } else {
    console.log(`Log audit: CLEAN (0 NREs / Guid Collisions / VEH crashes across ${copiedLogs.length} logs)`);
  }
  console.log("============================================================");

  process.exit(overallPassed ? 0 : 1);
}

main();
