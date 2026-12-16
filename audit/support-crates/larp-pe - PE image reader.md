---
crate: larp-pe
files:
  - crates/larp-pe/src/lib.rs (35 lines)
  - crates/larp-pe/src/image.rs (402 lines)
  - crates/larp-pe/src/implib.rs (66 lines)
  - crates/larp-pe/src/layout.rs (98 lines)
  - crates/larp-pe/Cargo.toml (15 lines)
lines: 616
tags: [audit, audit/larp-pe, topic/loader]
aliases: [PE parser, PE32+, exe parser, imports, exports, IAT, TLS callbacks, CodeView, PDB, import library, .lib, ImageInfo, larp_pe]
---
# larp-pe: reading the game's .exe and DLL files

**In one paragraph:** Xbox Series games are ordinary 64-bit Windows executables (PE32+ files) because the console CPU is an AMD Zen 2. Before VODKA can run one, its loader needs to know the file's sections, which system functions it imports and from which DLLs, what it exports, its thread-local-storage callbacks and so on. `larp-pe` reads all of that in one pass, read-only, using the `object` crate. It also reads COFF import libraries (`.lib`), which map each console API to the DLL that provides it. Patching is done elsewhere (larp-loader), using the raw header offsets in `layout.rs`.

## At a glance
| | |
|---|---|
| Job | Parse PE32+ x86-64 images and import libraries into plain Rust structs. |
| Runs on | Loader thread at start-up / module load. |
| Hot path? | No. Once per image. |
| Depends on | `object 0.41` (read-only PE/COFF/archive features, workspace `Cargo.toml:36`), `thiserror`. |
| Used by | [[larp-loader - prepare]] (`crates/larp-loader/src/prepare.rs:4-5`), larp-loader `resolve.rs`, `tls.rs`, `windows.rs`, `console_insn.rs:1133`; larp-hle `host.rs:3`, `lib.rs:68` (`ImportSymbol`). |

## How it works
- `ImageInfo::parse` (`image.rs:127-202`): requires a PE32+ file (`image.rs:128-133`) with machine AMD64 0x8664 (`image.rs:139-144`, `lib.rs:35`). Collects header fields (characteristics, timestamp, subsystem, DLL flags, image base, size, entry point, stack sizes), sections (`image.rs:146-157`), imports, delay-load imports, exports, TLS, CodeView, and whether relocations, exception table and load config exist (`image.rs:193-199`).
- **Imports** (`parse_imports`, `image.rs:257-278`; `entries`, `image.rs:305-326`): per DLL, each function by name+hint or ordinal, with the RVA of its 8-byte IAT slot. Uses the original-first-thunk name table, falling back to the IAT for old linkers (`image.rs:265-269`). Every IAT slot is checked to lie inside the image, since `object` does not check it (`image.rs:313-319`).
- **Delay imports** (`image.rs:280-301`), **exports** (`image.rs:328-356`, skipping address-0 gaps, with forwarders as `dll.name` or `dll.#ordinal`), **TLS** (`parse_tls`, `image.rs:358-396`: directory RVA, callback array, up to 1024 callbacks `MAX_TLS_CALLBACKS`, `image.rs:123`), **CodeView** (`image.rs:171-175`; `symbol_key` builds the symbol-server key GUID+age, `image.rs:106-120`).
- `rva_to_file_offset` (`image.rs:209-221`) handles padding and overflow from untrusted headers. `subsystem_name` names Windows GUI/CUI, Xbox (14) and Xbox code catalog (17) (`image.rs:227-236`).
- **Import libraries** (`ImportLibrary::parse`, `implib.rs:37-65`): each short-format import member becomes `dll!export` with kind code/data/const; other members are counted (`other_members`), the list sorted and deduplicated.
- **Raw offsets** (`layout.rs`): header field offsets, data directory indices, file/DLL flags, subsystem values, and helpers to find the optional header and a data directory (`layout.rs:68-98`).

## File by file
- **`lib.rs`** (35): module list, re-exports, `PeError` (`Unsupported`, `Malformed`), conversion from `object` errors, `MACHINE_AMD64`.
- **`image.rs`** (402): the parser above. No tests in this crate.
- **`implib.rs`** (66): import library reader.
- **`layout.rs`** (98): byte offsets and read helpers for the patcher.
- **`Cargo.toml`** (15): dependencies.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `ImageInfo::parse` | `image.rs:127` | One-pass image parse. |
| `ImageInfo::rva_to_file_offset` | `image.rs:209` | Address mapping. |
| `ImportModule`, `ImportEntry`, `ImportSymbol` | `image.rs:50-76` | Imports with IAT slots. |
| `TlsInfo`, `CodeViewInfo` | `image.rs:89-120` | TLS callbacks, build identity. |
| `ImportLibrary::parse` | `implib.rs:37` | `.lib` reader. |
| `layout::data_directory_offset` | `layout.rs:80` | Where to patch a directory. |

## Settings and environment variables
None.

## Log messages
None. Errors: `unsupported image: expected PE32+, found ...`, `unsupported image: machine 0x.... is not AMD64`, `malformed image: IAT at ... runs outside the image`, `malformed image: TLS directory outside of sections`, `truncated TLS directory`, `TLS callback array outside of sections`, `VA 0x... is outside the image` (`image.rs:130-401`), shown by the loader.

## Performance
Milliseconds once per image; no effect on frame rate.

## Risks, bugs and oddities
- **No unit tests in this crate**; correctness relies on the loader's tests and on `object`. Medium for maintainability.
- `SectionInfo::name` is the raw 8-byte name, so long section names (`/123` string-table form) are not resolved (`image.rs:150`). Low.
- TLS callbacks stop at 1024 silently (`image.rs:383`). Low.

## How it could be improved
1. Add tests with small hand-built PE files (imports, delay imports, TLS, forwarders, malformed IAT). **[stability]** Impact low-medium, effort small.
2. Cache `ImageInfo` per file hash to skip reparsing on relaunch (tiny gain). **[low-end]** Impact very low, effort small.

## Related
- [[larp-loader - prepare]], [[larp-loader - tls]], [[larp-loader - resolve]]
- [[larp-hle - host]]
