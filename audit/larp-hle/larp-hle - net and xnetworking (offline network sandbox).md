---
crate: larp-hle
files:
  - crates/larp-hle/src/modules/net.rs (879 lines)
  - crates/larp-hle/src/modules/xnetworking.rs (160 lines)
lines: 1039
tags: [audit, audit/larp-hle, topic/network, topic/privacy]
aliases: [network, offline, loopback, Winsock, ws2_32.dll, WinHTTP, winhttp.dll, connect blocked, name lookup blocked, DNS, proxy, WPAD, XNetworking, connectivity hint, UDP port 3074]
---
# Offline network sandbox (Winsock/WinHTTP) and XNetworking

**In one paragraph:** Overproof runs the game as if it were a console with no network cable. `net.rs` intercepts every way the game could reach the network through Windows' socket library (Winsock, `ws2_32.dll`) and HTTP library (WinHTTP): connections and UDP sends to anything except the PC itself (loopback, `127.x.x.x` and `::1`) fail, name lookups other than `localhost` fail, proxies are disabled, and listening sockets are narrowed to loopback so nothing outside can connect in. Everything else in those DLLs is Windows' own. `xnetworking.rs` answers the console's own networking API the way an offline console does: the network stack is "initialised" but has no connectivity, and anything needing the online service fails.

## At a glance
| | |
|---|---|
| Job | Block outbound and inbound network access while keeping loopback; offline XNetworking answers |
| Runs on | Title threads calling Winsock/WinHTTP; no threads of its own |
| Hot path? | Low: one check per connect/send/lookup; per UDP send with an address there is one extra `getsockopt` |
| Depends on | Host `ws2_32.dll` and `winhttp.dll` via the `host!` macro ([[larp-hle - files]]), [[larp-hle - xasync (task queues and async calls)]] |
| Used by | Title code; [[larp-hle - media and speech]] relies on it for the same rule in Media Foundation |

## How it works

### Winsock (`net.rs`)
- **Connects** (`connect`, `WSAConnect`, `WSAJoinLeaf`, `net.rs:223-351`): the `sockaddr` is parsed (`socket_addr`, `net.rs:101-114`); anything not loopback (including non-IP families) fails with `WSAENETUNREACH` and is logged once per destination (`reachable`, `net.rs:147-156`).
- **Connect by name** (`WSAConnectByNameA/W`, `net.rs:253-289`): only `localhost` or loopback literals; other literals get `WSAENETUNREACH`, names `WSAHOST_NOT_FOUND` (`reachable_name`, `net.rs:160-175`). **By list** requires every candidate to be loopback (`net.rs:300-326`).
- **`ConnectEx`**: `WSAIoctl` hands out Overproof's `connect_ex` wrapper instead of the real pointer (`net.rs:404-434`); the wrapper vets the address and then calls the real one (`net.rs:354-399`). `WSASendMsg` is handed out the same way. The multi-pointer query (Registered I/O) is refused with `WSAEINVAL` (`net.rs:415-418`).
- **Datagram sends** (`sendto`, `WSASendTo`, `WSASendMsg`, `net.rs:440-510`): a destination that is not loopback fails, unless the socket is a stream socket (Windows ignores the address there), checked with `getsockopt(SO_TYPE)` (`stream`, `net.rs:476-483`).
- **Bind** (`net.rs:516-536`): binding to all interfaces (`0.0.0.0` / `::`) is rewritten to `127.0.0.1` / `::1`; binding to another real address fails with `WSAEADDRNOTAVAIL`. Note: `[::]` becomes `[::1]`, so a dual-stack listener no longer hears IPv4 (shortcut, `net.rs:514-515`).
- **Name lookups** (`getaddrinfo`, `GetAddrInfoW`, `GetAddrInfoExA/W`, `gethostbyname`, `WSAAsyncGetHostByName`, `net.rs:540-628`): allowed only for empty names, `localhost` and IP literals (`resolvable`, `net.rs:179-192`); else `WSAHOST_NOT_FOUND`. Name-space queries (`WSALookupServiceBegin*`) are refused entirely (`net.rs:630-651`).
- **Reverse lookups** (`gethostbyaddr`, `WSAAsyncGetHostByAddr`, `getnameinfo`, `GetNameInfoW`, `net.rs:653-715`): non-loopback addresses come back numeric, or fail if a name is required (`name_info_flags`, `net.rs:207-219`).
- Old Winsock 1.1 ordinal imports (#2, #4, #20, #51, #52, #102, #103) map to the same wrappers (`net.rs:829-878`).

### WinHTTP (`net.rs`)
- `WinHttpConnect` to a non-loopback host fails with `ERROR_WINHTTP_CANNOT_CONNECT`, so no request or WebSocket can exist (`net.rs:721-738`).
- `WinHttpOpen` always forces "no proxy" (`net.rs:742-759`); setting a proxy later is accepted and ignored (`net.rs:762-775`); every proxy auto-detection function (WPAD/PAC) fails with `ERROR_WINHTTP_AUTODETECTION_FAILED` (`net.rs:777-827`).

### XNetworking (`xnetworking.rs`)
- Preferred local UDP multiplayer port: 3074 (sync and async, `xnetworking.rs:37`, `66-78`).
- Security information (the allow list from the online service) fails with `ERROR_NETWORK_UNREACHABLE` (`xnetworking.rs:80-112`); certificate verification fails the same way (`xnetworking.rs:114-121`).
- Connectivity hint: initialised, level 1 (no connectivity), cost unknown (`xnetworking.rs:53-62`); change notifications never fire (`xnetworking.rs:127-139`).
- Served under the provider id and the 2026 interface id (`xnetworking.rs:14-32`).

## File by file
- **`net.rs`** (879 lines): all Winsock and WinHTTP wrappers, address parsing helpers, once-per-destination logging, module registration for `ws2_32.dll` and `winhttp.dll`. No tests.
- **`xnetworking.rs`** (160 lines): the offline XNetworking object and its 18-slot table. No tests.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `socket_addr`, `raw_ip`, `loopback`, `loopback_name` | `net.rs:100-139` | Address parsing and the loopback rule |
| `reachable`, `reachable_name`, `resolvable`, `reverse_resolvable`, `name_info_flags` | `net.rs:145-219` | The checks |
| `once` | `net.rs:70-77` | Logs each blocked destination once (no payload) |
| `connect_ex`, `WSAIoctl` | `net.rs:354-434` | Extension-pointer interception |
| `bind` | `net.rs:516-536` | Narrow listeners to loopback |
| `WinHttpConnect`, `WinHttpOpen`, `no_auto_proxy` | `net.rs:721-827` | HTTP rules |
| `OFFLINE`, `connectivity_hint` | `xnetworking.rs:53-125` | Offline hint |

## Settings and environment variables
None. Constant: UDP port 3074 (`xnetworking.rs:37`).

## Log messages
All are debug level and logged once per kind and destination (`net.rs:70-77`):
| Message | Meaning |
|---|---|
| `network: connect blocked` | A connection to an outside address or name was refused |
| `network: datagram blocked` | A UDP send to an outside address was refused |
| `network: name lookup blocked` | A DNS lookup was refused |
| `network: reverse lookup blocked` | Reverse DNS refused / made numeric |
| `network: name-space query blocked` | `WSALookupServiceBegin` refused |
| `network: bind narrowed to loopback` / `bind blocked` | Listener rewritten / refused |
| `network: HTTP connection blocked` | WinHTTP connect to an outside host refused |
| `network: HTTP proxy ignored` / `HTTP proxy auto-detection blocked` | Proxy settings ignored |
| `security information: offline` | XNetworking allow list requested (URL shown) |

## Performance
- One parse and comparison per call; the `once` log uses a global mutex with a linear list of seen destinations (grows with distinct destinations; small in practice).
- Each UDP `sendto` with an address costs one extra `getsockopt` call (`net.rs:448`, `467`). Only relevant to loopback traffic, which is rare offline.
- No threads, no video memory. Blocking the network also means the game never waits on online timeouts, which helps load times.

## Risks, bugs and oddities
1. **Dual-stack listener loses IPv4** when `[::]` becomes `[::1]` (`net.rs:514-515`). Low.
2. **Not every path is covered**: only functions the title imports or looks up by name are wrapped (`net.rs:3-4`); a title using another DLL (for example WinINet, or raw `NtDeviceIoControlFile`) would not be filtered **(unsure whether any other module covers those)**. Low to medium for privacy.
3. **`WSAConnectByList` trusts the count** in the list (`net.rs:312-315`), as Windows does. Low.
4. **`once` list is unbounded** (`net.rs:71-76`). Very low.

## How it could be improved
1. **[stability]** Bind both `[::1]` and `127.0.0.1` for a dual-stack listener, or set `IPV6_V6ONLY` off on a loopback-only socket. Impact low, effort small.
2. **[maintainability]** Add unit tests for `local`-style rules here (`loopback_name`, `socket_addr`, `name_info_flags`), which are pure functions. Impact low, effort small.
3. **[stability]** Audit other network DLL imports (WinINet, `ws2_32` functions like `WSAConnectByNameEx`) in a title's import table at load and log any unwrapped ones. Impact low, effort small.

## Related
- [[larp-hle - media and speech]]
- [[larp-hle - xpackage, xstore, xsystem and xuser (offline console identity)]]
- [[larp-hle - xgameruntime, xgame and xgameui (runtime entry, title, dialogs)]]
