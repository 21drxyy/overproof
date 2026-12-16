---
crate: larp-hle
files:
  - crates/larp-hle/src/modules/files.rs (819 lines)
  - crates/larp-hle/src/modules/storage.rs (166 lines)
lines: 985
tags: [audit, audit/larp-hle, topic/files, topic/streaming, topic/saves]
aliases: [virtual drives, G drive, T drive, drive letters, path rewriting, CreateFileW hook, ReadFile hook, fread hook, persistent local storage, storage quota, long paths, MAX_PATH]
---
# Virtual drives, file calls and persistent local storage

**In one paragraph:** On the Xbox the game's files live on their own drives (`G:\` for the game package, `T:\` for temporary files, and a drive for persistent local storage). `files.rs` gives host folders such drive letters and hooks every Windows and C-runtime function the game uses with a path, rewriting `X:\...` into the real folder. It also wraps `ReadFile` and `fread` so that reads into game memory that the GPU side watches do not fail. `storage.rs` answers the game's "where is my persistent storage and how much space is left" questions, using a virtual drive over a per-game folder.

## At a glance
| | |
|---|---|
| Job | Map drive letters to host folders; rewrite paths; safe reads into watched game memory; persistent storage path and quota |
| Runs on | Whatever game thread opens or reads a file; DirectStorage opens archives through `CreateFileW` (`dstorage.rs:143`) |
| Hot path? | `ReadFile`/`fread` for the game's own synchronous reads: yes. Path rewriting: only at opens |
| Depends on | `larp_gpu` (`kernel_write_begins`, `kernel_wrote`, `title_memory_reading`), `runtime::title()`, `xasync` |
| Used by | The game; [[larp-hle - dstorage (DirectStorage scheduler and workers)]]; `placement.rs` and `kernel.rs` reuse its `host!` macro |

## How it works

### Drives (`files.rs:40-94`)
- `DRIVES` (`files.rs:42`) is a mutex-protected list of (letter, host folder).
- `mount` (`files.rs:50`) picks the **highest letter from Z down to D that the host does not use** for a folder (storage uses this), so no real drive is hidden.
- `mount_at` (`files.rs:69`) forces a letter (the console's fixed `G:` and `T:`); a real host drive with that letter is hidden from the game.
- Log: `virtual drive: mounted` (debug), with `hides_host_drive`.

### Path rewriting (`translate`, `files.rs:140`)
- Recognises `X:\..`, `X:/..`, `X:`, `X:name` and `\\?\X:\..`.
- If the host path would be 248 characters or longer, it builds a `\\?\` long path itself, resolving `.` and `..` (never above the root) and turning `/` into `\` (`verbatim`, `files.rs:106`), lifting Windows' 260-character limit.
- Narrow (ANSI) paths on a virtual drive are converted to wide and sent to the host's wide function (`narrow`, `files.rs:214`), so folders with non-ANSI names work.
- Every path is logged at trace level: `title path: passed to the host`.

### Hooked functions (`module`, `files.rs:763`)
kernel32: `CreateFileW/A`, `CreateFile2` (Bink video), `DeleteFileA/W`, `RemoveDirectoryW`, `SetFileAttributesW`, `GetFileAttributesA/W/ExW`, `CreateDirectoryW`, `GetDiskFreeSpaceExW`, `GetDiskFreeSpaceW` (asks for the volume root of the host folder, `files.rs:417`), `FindFirstFileW/ExW`, `MoveFileExW`, `SetCurrentDirectoryA`. CRT: `_wfopen`, `_wfopen_s`, `_wfsopen`, `fopen`, `fopen_s`, `_open`, `_wopen`, `_wstat64`, `_stat64i32`, `remove`, `_wchmod`, `_wutime64`. C++: both `_Fiopen` overloads. The `host!` macro (`files.rs:27`) looks up the real function once and panics if Windows lacks it.

### `ReadFile` (`files.rs:527`)
The GPU side write-protects blocks of game memory to notice the game's writes. A kernel read into such a block fails instead of faulting. So: `kernel_write_begins` opens the destination, `title_memory_reading` keeps the mapping stable during the read, the host `ReadFile` runs, then `kernel_wrote` tells the GPU side the bytes changed, and the original last-error is restored. An overlapped read that completes later logs `ReadFile: an overlapped read into title memory completes later; ...` (warn, at powers of two), because its consumers are told too early.

### `fread` (`files.rs:581`)
Reads in 1 MiB chunks into a per-thread side buffer, then copies into the game's buffer from user mode (which faults into the guard correctly). Costs one extra memory copy per `fread`. The side buffer shrinks back to 1 MiB after a larger use.

### Persistent local storage (`storage.rs`)
- Registered by interface ids `PROVIDER`/`IID` and the 2026 id (`storage.rs:16-39`).
- `folder` (`storage.rs:50`): mounts the game's storage folder (under the data directory, never the cache) as a drive letter and returns `X:\`. The comment explains why: one title keeps only the part before the last `:\`, so a real `C:\Users\...` path would make it write to the root of `C:`.
- `path_size`, `path` (`storage.rs:58-73`): a too-small buffer returns `E_FAIL` as on Xbox.
- `space_info` (`storage.rs:135`): used = recursive size of the folder (`used_bytes`, `storage.rs:87`), total = the manifest's quota, available = the quota's rest limited by real free disk space (`disk_free`, `storage.rs:102`).
- `prompt_for_space` (`storage.rs:143`): nobody can be asked, so it succeeds if the quota has room, else `E_ABORT`.

## File by file
- `files.rs`: virtual drives, path translation, every path-taking import, and the safe `ReadFile`/`fread`. No tests.
- `storage.rs`: the persistent local storage provider: path, space info, space prompt. No tests.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `host!` | `files.rs:27` | Call the real host function |
| `mount`, `mount_at` | `files.rs:50`, `69` | Give a folder a drive letter |
| `translate`, `verbatim` | `files.rs:140`, `106` | Rewrite a path |
| `wide`, `narrow`, `widen` | `files.rs:189-249` | Path and mode conversions |
| `ReadFile`, `fread` | `files.rs:527`, `581` | Reads into guarded game memory |
| `folder`, `space`, `used_bytes`, `disk_free` | `storage.rs:50-133` | Storage path and quota |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| none | | | |
| `LONG` | 248 chars | When to switch to `\\?\` paths | `files.rs:101` |
| `fread` chunk | 1 MiB | Side buffer size | `files.rs:588` |

## Log messages
- `virtual drive: mounted` (debug).
- `title path: passed to the host` (trace): every path the game uses; useful to find a missing file.
- `ReadFile: an overlapped read into title memory completes later; ...` (warn).

## Performance
- `translate` locks `DRIVES` for every path; opens are rare, so negligible.
- `ReadFile` adds two GPU-side notifications per read; `fread` adds a copy. Neither is on the DirectStorage path, which reads with its own code.
- `used_bytes` walks the whole storage folder on every space query (`storage.rs:124`); fine for small save folders.

## Risks, bugs and oddities
- Overlapped `ReadFile` into game memory tells consumers before the data arrives (`files.rs:551-566`). Logged; believed unused by the game. Confidence: medium.
- `mount` returns `None` if all letters D-Z are taken; storage then reports `NOT_SUPPORTED` (`storage.rs:61`). Confidence: high.
- `host!` panics if a host DLL lacks a function (`files.rs:32`); only on exotic Windows builds. Confidence: high.

## How it could be improved
1. **Cache `used_bytes`** **[maintainability]**: keep a running total updated on writes instead of walking the folder per query. Impact low, effort small.
2. **Skip the `fread` side copy when the destination is not guarded** **[stutter]**: ask `larp_gpu` whether the range is watched. Impact low, effort medium.
3. **Log mounted drives at info level once** **[maintainability]**: so users can see where `G:` and storage point. Impact low, effort small.

## Related
- [[larp-hle - dstorage (DirectStorage scheduler and workers)]]
- [[larp-hle - kernel, lifecycle, waits and module list]]
- [[larp-hle - xgamesave]] (other agent)
