# Azure MANA RoCEv2: single-core VMs

[Current scoreboard](current/scoreboard.md) · [Run method and exclusions](current/README.md) · [Benchmarks](../README.md)

The current results compare native v3 streams with TCP on two single-core
Azure Guest RDMA VMs. The regular run includes busy-poll echo. For the
dedicated FD vs SharedFd comparison, use the exhaustive collection below.

## Archive

- [2026-12-21–22: exhaustive Ubuntu 26.04 scoreboard](archive/2026-12-22-full/scoreboard.md) and [method](archive/2026-12-22-full/README.md)
- [2026-12-21: Ubuntu 26.04 migration](archive/2026-12-21/ubuntu-26-04.md)
- [2026-12-19: stream API experiments](archive/2026-12-19/stream-apis.md)
- [Ubuntu 24.04 v1 scoreboard](../../archive/v1/bench/azure-mana-rocev2-small/scoreboard.md)
