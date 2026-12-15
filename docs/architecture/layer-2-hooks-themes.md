# Schicht 2: Native Hooks, Signatur-Scanning & Theme-Engine

**Crates:** `voxcord-core`, `voxcord-theme`, `tools/sigscan`  
**Verantwortung:** Build-spezifische Eingriffe in Phoenix (Mana-Theme-Tokens, später native GPUI-UI-Integration) — maximal robust gegenüber Rust-Compiler-Änderungen und abgesichert gegen manipulierte Offsets.

---

## 1. Realitätscheck: Warum klassische C-Hooks bei Rust brechen

Discord Phoenix ist eine statisch gelinkte, vollständig gestrippte Rust-Binary (~340 MB). Das hat direkte Konsequenzen für das Hook-Design:

1. **Instabile `extern "Rust"` Calling Convention:** Der Rust-Compiler darf Funktionsparameter in beliebige Register packen, Struct-Felder umsortieren (kein `#[repr(C)]`), Zero-Sized Types wegoptimieren und Funktionen aggressiv inlinen oder monomorphisieren.
2. **Kein blindes `extern "C"`-Casten:** Wer eine interne Rust-Funktion als `extern "C" fn(...)` hookt, riskiert Register-Korruption und zufällige Abstürze beim nächsten `rustc`-Update.

### Voxcords Hook-Hierarchie (von stabil nach fragil)

| Priorität | Technik | Stabilität | Typischer Einsatz in Voxcord |
|---|---|---|---|
| **1 (Bevorzugt)** | **Data-Patch / Global-State-Override** | Hoch | Mana-Farbpaletten / Token-Tabellen im Speicher direkt überschreiben (kein Code-Trampolin im Render-Hotpath!) |
| **2** | **FFI- / C-ABI- & OS-Framework-Hooks** | Hoch | Schnittstellen zu `libdiscord_media_core.dylib`, System-APIs, CEF, Metal/Win32 |
| **3** | **VTable- / Trait-Object-Hooks** | Mittel | GPUI `View` / `Element` Trait-VTables (gut über Typnamen-Strings auffindbar) |
| **4 (Letztes Mittel)** | **Register-bewusster Inline-/Mid-Function-Hook** | Niedrig | Nur wenn kein Data- oder VTable-Anker existiert; Register-Layout wird explizit in `offsets.json` hinterlegt |

---

## 2. Plattform-Details für das Hook-Backend

| Plattform / Arch | Besonderheiten | Geplantes Backend |
|---|---|---|
| **macOS ARM64 (Apple Silicon)** | Fixe 4-Byte-Instruktionen; strenge W^X-Seiten (`vm_protect` / `mach_vm_remap` für Code-Pages); `sys_icache_invalidate` nach Patch; ggf. Pointer Authentication (PAC) | **Frida Gum** (`frida-gum` static lib) oder eigene minimalistische ARM64-Trampolin-Engine (Evaluation in `Exp 0.4`) |
| **Windows x64** | Variable Instruktionslänge (x86_64); RIP-relative Instruktionen müssen beim Relokieren ins Trampolin umgeschrieben werden; `VirtualProtect` + `FlushInstructionCache` | **Frida Gum** oder `retour` / `minhook`-Klasse (einheitliche API über `frida-gum` spart doppelte Disassembler-Wartung) |

> **Empfehlung:** `frida-gum` (als statisch gelinkte C-Bibliothek, **ohne** den Frida-Server/Gadget-Overhead) bietet produktionserprobtes ARM64- und x86_64-Relocating, `Interceptor` + `Stalker`-Grundlagen und löst die schwierigsten Instruktions-Relokations-Edgecases auf beiden Zielplattformen einheitlich. Entscheidung nach `Exp 0.4`.

---

## 3. Automatisches Signatur-Scanning (`tools/sigscan`)

Trotz Stripping enthält Phoenix ~5.500 First-Party `.rs`-Dateipfade (`ld_desktop_src/misc/incubator/libdiscord/...`), Rust-Typnamen (`gpui::view::ViewElement<...>`) und Mana-Token-Strings.

### Ablauf der Offline-Analyse (`tools/sigscan`)
1. **String-Anker suchen:** Z. B. Pfade aus `mana-gpui-tokens/src/...` oder Typnamen wie `discord_desktop_user_settings::nav::settings::...`.
2. **XRefs auflösen:** Alle Referenzen aus `.text` / `__TEXT,__text` auf diese Strings bestimmen (auf ARM64: `ADRP` + `ADD` Paare; auf x64: `LEA reg, [rip + disp32]`).
3. **Funktionsgrenzen bestimmen:** Über Exception-/Unwind-Tabellen (`.pdata` auf Windows PE, `__eh_frame` / `__unwind_info` auf macOS Mach-O) exakt Start- und Endadresse der Funktion ermitteln.
4. **Signatur generieren:** Eindeutige Byte-Signatur mit Wildcards (`??`) für relative Sprung-/Daten-Offsets extrahieren und gegen die gesamte Binary auf **Eindeutigkeit (genau 1 Treffer)** prüfen.

---

## 4. Signierte Offset-Datenbank (`offsets.json`)

Eine ungeprüfte Remote-`offsets.json` wäre eine kritische Sicherheitslücke (Remote Code Execution durch manipulierte Patch-Adressen). Deshalb gelten strenge Regeln:

### Schema (`offsets.json`)
```json
{
  "schema_version": 1,
  "generated_at": "2026-12-15T15:00:00Z",
  "builds": {
    "<binary_sha256>": {
      "platform": "macos-arm64",
      "phoenix_version": "2.0.101321",
      "channel": "stable",
      "targets": {
        "mana_token_table": {
          "kind": "data_xref",
          "rva": "0x12AB3400",
          "verify_bytes": "F4 4F BE A9 ?? ?? ?? ?? FD 7B 01 A9",
          "verify_offset": 0,
          "required": false
        },
        "gpui_settings_nav": {
          "kind": "function_hook",
          "rva": "0x089F1200",
          "verify_bytes": "?? ?? ?? 90 ?? ?? ?? 91 ...",
          "abi": {
            "calling_convention": "aapcs64_custom",
            "arg_registers": ["x0", "x1"]
          },
          "required": false
        }
      }
    }
  }
}
```

### Drei-Stufen-Verifikation zur Laufzeit
1. **Kryptografische Signatur:** `offsets.json` wird nur geladen, wenn `offsets.json.sig` mit dem **fest in `voxcord-core` einkompilierten Ed25519-Public-Key** verifiziert werden konnte.
2. **Build-Match:** Der `binary_sha256` der aktuell laufenden Phoenix-Binary muss exakt übereinstimmen.
3. **Lokale Byte-Prüfung:** Vor jedem einzelnen Hook/Data-Patch prüft `voxcord-core`, ob die Bytes an `base_addr + rva` exakt mit `verify_bytes` übereinstimmen **und** ob die Adresse innerhalb einer gültigen Code-/Daten-Sektion der Phoenix-Binary liegt. Schlägt die Prüfung fehl, wird genau dieses Target deaktiviert (`hook.degraded`).

---

## 5. Mana-Theme-Engine (`voxcord-theme`)

Ziel von Phase 2 ist ein performantes, absturzsicheres Theming für GPUI ohne CSS:

### Wie Mana-Themes technisch greifen
1. **Analyse in Phase 0 (`Exp 0.4`):** Klären, ob `mana-gpui-tokens` seine semantischen Tokens (`background-primary`, `text-muted`, …) als:
   - statische Palette / Tabelle im Speicher hält → **Data-Patch + GPUI-Redraw-Trigger** (Best Case: 0 % Render-Overhead!), oder
   - dynamisch über eine Lookup-Funktion `resolve_token(theme_id, token_id) -> Hsla` auflöst → **schlanker Hook** mit `AtomicPtr` auf eine Lock-Free Override-Tabelle (`[Option<Hsla>; NUM_TOKENS]`).
2. **Hot-Reload:** Ein File-Watcher (`notify`-Crate) beobachtet `Voxcord/themes/`. Bei Änderungen wird die TOML-Datei neu geparst, validiert, atomar in die Override-Tabelle getauscht und ein Fenster-Redraw angestoßen.
3. **Fallback bei unbekanntem Build:** Falls der Mana-Hook nach einem Phoenix-Update temporär ausfällt, bleiben zumindest die über Schicht 1 freigeschalteten nativen `ClientTheme`-Presets nutzbar.

---

## 6. Ausblick Phase 3: Native UI-Integration

Für Eingriffe in die GPUI-Oberfläche (Settings-Tab, Kontextmenü, Chatbar-Buttons, Badges) gilt dasselbe Prinzip wie bei Plugins:
- Plugins erhalten **keinen** direkten Zugriff auf GPUI-Pointer oder Rust-Structs.
- Stattdessen bietet `voxcord-core` eine kleine, deklarative Menge an **UI-Slots** (z. B. `registerContextMenuItem`, `registerChatBarButton`, `registerSettingsPanel`), die intern über wenige, zentral gewartete Schicht-2-Hooks gerendert werden.
- So muss bei einem Phoenix-Update nur `voxcord-core` angepasst werden — kein einziges Community-Plugin bricht.
