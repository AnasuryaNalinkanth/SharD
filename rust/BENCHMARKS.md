# Rust build vs Python v0.4.0

Same PC (i7-12650H, Windows 11), same data folder layout, local storage
(20 MB pieces, AES-256-GCM on), a 400 MB file uploaded and downloaded through
the local API, then 300 small files listed. Both servers run headless.
Reproduce: `powershell -File rust\tools\bench.ps1 -Which rust -Port 53191`
(and `-Which python -Port 53192`).

| | Python 0.4.0 | Rust 0.5.0 | |
|---|---|---|---|
| SharD.exe size | 31.5 MB | 12.7 MB | 2.5x smaller |
| Start to first answer | 1,844 ms | 44 ms | ~40x faster |
| Idle RAM (server, signed in) | 61 MB | 11 MB | 5.5x less |
| Peak RAM during 400 MB up + down | 122 MB | 32 MB | 3.8x less |
| CPU time for 400 MB up + down | 5.4 s | 3.1 s | 1.7x less |
| Upload through the API | 129 MB/s | 176 MB/s | 1.4x |
| Download (rebuild + verify) | 133 MB/s | 272 MB/s | 2x |
| List 300 files | 117 ms | 26.5 ms | 4.4x faster |
| AES-256-GCM encrypt / decrypt | 1.8 / 1.7 GB/s | 3.9 / 3.3 GB/s | ~2x |

Upload/download here are bounded by the disk and the test client
(PowerShell), not the engine. Over Discord, transfer speed is set by
Discord's upload limits and the network, so it stays about the same.
