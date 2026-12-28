![banner](images/gemdota_banner.webp)

[![BSD3 licensed][bsd-badge]][bsd-url]
[![Discord chat][discord-badge]][discord-url]

[bsd-badge]: https://img.shields.io/badge/license-BSD3-blue.svg
[bsd-url]: https://github.com/alexstanovoy/gemdota/blob/main/LICENSE
[discord-badge]: https://img.shields.io/badge/dynamic/json?url=https%3A%2F%2Fdiscord.com%2Fapi%2Finvites%2FCDdYvJMAsA%3Fwith_counts%3Dtrue&query=%24.approximate_member_count&label=discord&suffix=%20total&logo=discord&logoColor=white&color=5865F2
[discord-url]: https://discord.gg/CDdYvJMAsA

[**Play in Browser!**](https://play.dotaoss.com) | [Discord](https://discord.gg/CDdYvJMAsA)

_Currently in alpha._

Official client for DotaOSS. For the game simulator and server, see [dotaoss](https://github.com/alexstanovoy/dotaoss).

- **Native and web**. Native Vulkan and browser WebGPU are supported, playing live matches over the network and offline `.drp` replays.
- **Faithful**. Pixel-perfect render of Source 2 models, animations, particles, Panorama HUD, scenes and audio.
- **Crazy fast**. The client targets to be playable in its full glory even on not state of the art smartphones, in browser. Performance is measured in p99 frames to prevent freezes rather than average, and energy consumption is metered to prevent wasted computations.
- **Secure**. Any external input, be it server orders or replay files, is considered hostile by default. This means the highest security standards which are supported by model checking, fuzzing, mutation testing and compile-time lints.
- **Deterministic render**. Every render and audio tick is predetermined by the game state, including every Source 2 asset, allowing to have golden renders on level not seen before even in Chromium CI pipelines.

## Valve assets

`gemdota` releases ship no Valve game assets. An offline cooker reads a user's own local Dota 2 installation via [`heatel`](https://github.com/alexstanovoy/heatel) to build local caches and web packs.

## Documentation

- [**Development**](docs/development.md): The project's goals, non-goals, architecture notes, guides for developers, and verification gates.
- [**gemdota structure**](docs/structure.md): A high-level structure of the workspace crates.

## Donations

If you like this project and want to contribute, consider a donation.

Currency | Credentials
---------|-------------
USD      | [Ko-fi](https://ko-fi.com/alexstanovoy)
USDT     | ERC20: `0xB7bc051CdB52a255aF838Cb01d43d701731de090` <br> BEP20: `0xB7bc051CdB52a255aF838Cb01d43d701731de090` <br> TRC20: `TP15FHdLmYwCDhAT89HY7grT7Hb4vVjcAL`
USDC     | ERC20: `0xB7bc051CdB52a255aF838Cb01d43d701731de090`
Dash     | DashPay: `alexstanovoy` <br>  L1: `XcAs9NuAMPsPGAj466rs5kHK8zKtKJB25P`
Bitcoin  | `bc1q9m3h3w9tjl85rsqg0jmq6z4ywkjp9wkr6v4l06`
Ethereum | `0xB7bc051CdB52a255aF838Cb01d43d701731de090`
Monero   | `4AEAoPKNjZSbdyB6T6Li1qRu1vcfPqdapa3tx1NgWfceZpxaRuop9WEWxPcTPRVBnVaxTgmiG4xgA2M1mNEZoWvz9zrgcur`
Zcash    | `tu10ljack2j3ye6yzwmwv5nh786tez0ejpulhnmk5kjpyrge5qvt4astw68f0jafxkcf8exzaftce9yrcr99q3n2faa`

## License

gemdota is a forever open, free project. Licensed under BSD-3-Clause, see [LICENSE](LICENSE).
