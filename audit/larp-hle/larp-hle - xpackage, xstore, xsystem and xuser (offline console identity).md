---
crate: larp-hle
files:
  - crates/larp-hle/src/modules/xpackage.rs (329 lines)
  - crates/larp-hle/src/modules/xstore.rs (440 lines)
  - crates/larp-hle/src/modules/xsystem.rs (283 lines)
  - crates/larp-hle/src/modules/xuser.rs (324 lines)
lines: 1376
tags: [audit, audit/larp-hle, topic/runtime, topic/licensing]
aliases: [XPackage, package, chunks, install progress, game language, LARP_GAME_LANGUAGE, locale, XStore, store, licence, license, DLC, add-ons, LARP_OWNED, durables, Ultimate Edition, XSystem, console id, device id, sandbox RETAIL, ConsoleMode, Series X, Series S, device type, XUser, user, gamertag, Player, XUID, privileges, signed in]
---
# Offline console identity: package, store licences, system info and the user

**In one paragraph:** Four runtime areas that describe "who and what" the game is running on, all answered as one offline retail console with one signed-in adult user named "Player". **XPackage** says the game is fully installed and launchable (every chunk ready) and reports the game language. **XStore** says the game's own licence is valid (a full, owned copy), that you own only the add-ons you list in `LARP_OWNED`, and that everything needing the online store fails. **XSystem** gives fixed console and device ids, the "RETAIL" sandbox, and tells the game whether it is on a Series X or Series S through a fake registry value. **XUser** provides the single user with every privilege granted.

## At a glance
| | |
|---|---|
| Job | Offline answers for package, store, system and user runtime areas; fake `ConsoleMode` registry value |
| Runs on | Title threads; all async calls complete immediately through `xasync::finished*` |
| Hot path? | No (except `package_bytes`, a one-time recursive folder walk, see Performance) |
| Depends on | [[larp-hle - xasync (task queues and async calls)]], [[larp-hle - runtime]] (title id, store id, main image path), [[larp-hle - kernel]] (locale, `LARP_GAME_LANGUAGE` override), [[larp-gpu - console]] (Series X/S choice) |
| Used by | Title through `QueryApiImpl` ([[larp-hle - xgameruntime, xgame and xgameui (runtime entry, title, dialogs)]]); `xuser::XUID` by [[larp-hle - xgamesave (game saves)]]; `xpackage::identifier` by XStore |

## How it works

### XPackage (`xpackage.rs`)
- The package is the folder of the game's executable (`G:` to the game) (`xpackage.rs:1-3`). Its identifier is the title id in 8 hex digits (`identifier`, `xpackage.rs:39-43`); calls naming any other package get `NO_PACKAGE` (`0x89245208`).
- `is_packaged` is true; install monitors are a fixed handle; progress reports total = installed = launch bytes = the size of the package folder, launchable and completed (`xpackage.rs:77-126`).
- **Chunk availability** always "ready" (0), every selector counts as installed (shortcut, `xpackage.rs:139-155`); installing chunks completes at once; download estimate is 0 bytes; uninstalling chunks is accepted but removes nothing (`xpackage.rs:157-222`).
- No other packages (DLC content) are installed: enumerate lists nothing, mounting fails with `NO_PACKAGE`, uninstalling another package is refused (`xpackage.rs:224-269`).
- **Game language** (`user_locale`, slot 0x58, `xpackage.rs:271-286`): `LARP_GAME_LANGUAGE` if set (read by [[larp-hle - kernel]]), else the Windows user locale, else `en-US`.

### XStore (`xstore.rs`)
- Contexts, queries and licences are fixed addresses; a licence's validity is *which* address it is (`xstore.rs:53-62`).
- **Game licence** (`game_license`, `xstore.rs:206-235`): active, full (not trial, not disc), no expiry, SKU `<store id>/0010`.
- **Package licence**: valid only for the game's own package identifier (`xstore.rs:136-145`).
- **Add-on (durable) licences** (`xstore.rs:146-187`): valid only for store ids listed in `LARP_OWNED` (comma separated, case-insensitive, for example `9PN4LLBR8RCH` the Ultimate Edition Upgrade). Every id the game asks about is logged once with the answer, so the log shows which ids the game checks.
- **Entitled products** query: always empty (`xstore.rs:94-126`).
- Everything needing the store service (associated products, consumables, fulfilment, collection/purchase ids, purchase/product/redeem pages, update checks, downloads) completes with `0x89245301` "failed to communicate with the store network" (`offline`, `xstore.rs:70-73`, `237-329`). The game's store id maps to its package identifier (`xstore.rs:331-346`). Licence-change callbacks never fire.

### XSystem (`xsystem.rs`)
- Console id `000...0001` (38 characters), sandbox `RETAIL`, a fixed base64 device id (`xsystem.rs:34-39`, `61-70`).
- Analytics info: OS and hosting OS 10.0.22000, family `Xbox`, form = the console model name chosen in [[larp-gpu - console]] (`xsystem.rs:81-115`).
- **Device type** (`mod device_type`, `xsystem.rs:133-282`): code inside the game reads `HKLM\Software\Microsoft\Windows NT\CurrentVersion\OEM\ConsoleMode` via `RegOpenKeyW`/`RegOpenKeyExW`/`RegQueryValueExW`. Overproof intercepts exactly that key, returns a fake handle, and answers `ConsoleMode` = `0x64` for Series X or `0x60` for Series S (`console_mode`, `xsystem.rs:163-168`). All other registry calls go to Windows. This is how the game decides which console's settings (resolution, quality presets) to use.

### XUser (`xuser.rs`)
- One user: XUID `0x0009000000000001`, local id 1, gamertag `Player` (empty modern suffix), not a guest, signed in, age group adult (3) (`xuser.rs:57-59`, `138-194`).
- `XUserAddAsync` with any options returns that user via a real async provider (`xuser.rs:100-137`).
- Every privilege is granted with no deny reason; resolving a privilege succeeds at once (`xuser.rs:175-212`).
- Token and signature requests (online service auth) fail with `0x89245111` (`xuser.rs:214-248`).
- No input device is associated with the user (`find_for_device` returns `USER_NOT_FOUND`, `xuser.rs:265-268`); change events never fire.

## File by file
- **`xpackage.rs`** (329 lines): package identity, progress, chunks, mounts, enumeration, locale; 40-slot table. No tests.
- **`xstore.rs`** (440 lines): licences, `LARP_OWNED`, offline store calls; 76-slot table. No tests.
- **`xsystem.rs`** (283 lines): ids, analytics, the `ConsoleMode` registry interception (registered as module "device type" for `advapi32.dll` and `api-ms-win-core-registry-*`). No tests.
- **`xuser.rs`** (324 lines): the single user, gamertag and device objects. No tests.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `identifier`, `is_ours`, `package_bytes` | `xpackage.rs:39-69` | Package identity and size |
| `user_locale` | `xpackage.rs:273-286` | Game language |
| `owned_ids`, `license_for_durables_async` | `xstore.rs:151-184` | `LARP_OWNED` add-on licences |
| `game_license` | `xstore.rs:206-223` | Full game licence |
| `offline` | `xstore.rs:70-73` | Store-network failure |
| `device_type::console_mode`, `RegQueryValueExW` | `xsystem.rs:163-260` | Series X/S answer |
| `XUID`, `LOCAL_ID`, `GAMERTAG` | `xuser.rs:57-59` | User identity |
| `check_privilege` | `xuser.rs:176-189` | All privileges granted |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_OWNED` | empty | Comma-separated store ids of add-ons whose licences are valid | `xstore.rs:154` |
| `LARP_GAME_LANGUAGE` | Windows user locale | Locale string returned to the game | `xpackage.rs:274` (read in [[larp-hle - kernel]]) |
| Console model | user's choice in [[larp-gpu - console]] | Series X `0x64` / Series S `0x60` `ConsoleMode` | `xsystem.rs:256` |

## Log messages
| Message | Level | Meaning |
|---|---|---|
| `store: add-ons the user owns (LARP_OWNED)` | info | Parsed `LARP_OWNED` list |
| `store: durable licence asked` | info | Each add-on id the game checks, once, with `owned=` |
| `store call: offline` | debug | A store-service call failed offline (`what=`) |
| `packages: enumerated, none installed` | debug | Game listed content packages |
| `package mount: not installed` / `package uninstall: refused` | debug | DLC package operations |
| `device type: read` | debug | Game read `ConsoleMode` (shows model) |
| `XUserAddAsync: the offline local user` | debug | User added |
| `token and signature: offline` | debug | Online auth requested (URL shown) |

## Performance
- **`package_bytes`** (`xpackage.rs:50-69`) walks the **entire game folder recursively** the first time progress is requested, on the calling title thread. For a game of 100+ GB with many files this can take from tens of milliseconds to seconds on a SATA SSD with a cold cache **(unsure of this title's file count)**. It is cached afterwards.
- Everything else is constant-time. No threads, no video memory.
- The Series X/S answer decides which console profile the game uses. On the owner's RTX 2070 8 GB, the Series S profile is the lighter one (lower internal resolution and settings) **(unsure exactly what this title changes per model; see [[larp-gpu - console]])**.

## Risks, bugs and oddities
1. **One-time recursive folder walk on a title thread** (`xpackage.rs:65-68`). Possible startup hitch. Medium.
2. **Uninstalling chunks does nothing** (`xpackage.rs:212-222`) so the game's chunk manager still sees them. Low.
3. **Every selector counts as installed**, even invalid ones (`xpackage.rs:140-143`). Low.
4. **`enumerate` of the game kind lists nothing**, not this installation (`xpackage.rs:257-259`). Low.
5. **`LARP_OWNED` trust model**: any id listed is treated as owned; the code deliberately grants nothing by pattern (`xstore.rs:146-150`). Low.
6. **Identity is fixed**: every Overproof user has the same console id, device id and XUID (`xsystem.rs:34-39`, `xuser.rs:57`). Harmless offline. Low.

## How it could be improved
1. **[stutter]** Compute `package_bytes` on a background thread at start-up (or from a cheap estimate such as the volume's used space for the folder) so the first progress query never walks the disk on a title thread. Impact low to medium (one-time), effort small.
2. **[low-end]** Document in the launcher that choosing Series S (`ConsoleMode 0x60`) is the lighter profile for 8 GB cards, if measurements confirm it. Impact potentially high for the owner, effort small.
3. **[maintainability]** Return the invalid-selector error for selectors not in the package layout, matching the console. Impact low, effort medium.

## Related
- [[larp-gpu - console]]
- [[larp-hle - xgamesave (game saves)]]
- [[larp-hle - xgameruntime, xgame and xgameui (runtime entry, title, dialogs)]]
- [[larp-hle - kernel]]
- [[larp-hle - net and xnetworking (offline network sandbox)]]
