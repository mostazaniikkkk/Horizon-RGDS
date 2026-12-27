# Horizon for the Anbernic RG DS

Minecraft: Java Edition 26.3 on two screens, in an unofficial build of
[Horizon Android](https://github.com/GoyDevv/Horizon-Android) made for a single console: the **Anbernic RG DS** (RK3568,
one-core Mali-G52, 3 GB of RAM, two 640×480 screens, stock Android 14).

Horizon rewrites the game in Rust with `wgpu`. This edition changes its renderer and its interface for this console only;
other devices are not a goal here.

<p align="center">
  <img src="docs/media/rgds/two-screens.png" width="420" alt="The game on the top screen; inventory, map and hotbar on the bottom one" />
  <img src="docs/media/rgds/title.png" width="420" alt="The title on the top screen and its menu on the bottom one" />
</p>

## Two screens

- **Top:** the game alone, in native 4:3 at 640×480.
- **Bottom:** a touch panel with the inventory, crafting, the map, the hotbar and the menus.
- The minimap and the coordinates show only where the world allows cheats.
- The on-screen touch controls of the phone version are gone: the console has its own buttons.
- Off by default: a light aim assist, for single player only, and distant mobs animated less often.

## Screenshots

Taken on the console, at its own resolution.

| Hills | Open sea |
| :---: | :---: |
| ![Forested hills under clouds](docs/media/rgds/hills.png) | ![The sea with kelp near its surface](docs/media/rgds/sea.png) |

| Rain | Under the sea |
| :---: | :---: |
| ![A flowery hill in the rain](docs/media/rgds/rain.png) | ![Seagrass and kelp on the sea floor](docs/media/rgds/seagrass.png) |

## Performance

The aim is to never go below 30 fps, so what counts is each frame as the screen shows it, not the game's own counter. With
both screens on, clouds on and a render distance of 8 chunks:

| Scene | Average on screen | Frames below 30 fps |
| --- | ---: | ---: |
| Walking, sun | 57.6 fps | 1 of 811 |
| Flying, sun | 50.2 fps | 0 of 849 |
| Loading new terrain, sun | 47.3 fps | 0 of 636 |
| Walking, rain | 52.8 fps | 0 of 703 |
| Flying, rain | 43 fps | 1 of 1393 |
| Loading new terrain, rain | 41 fps | 0 of 972 |
| Looking down at a sea full of seagrass, sun | 38.2 fps | 0 of 443 |
| The same in the rain (measured one build earlier) | 33.4 fps | 3 of 695 |

These are short runs in one test world; other places may be heavier.

What it does for this GPU:

- Shaders of its own for terrain, clouds and rain.
- Fewer vertices: equal block faces, kelp and tall seagrass are joined, and what is hidden, turned away or out of view is
  left out before the GPU sees it.
- Vertical sync, with frames sent from a thread of their own.
- The interface in one pass, terrain memory created ahead, and shaders cached on disk.

## Building

You need Python 3.10+, JDK 17 or 21, Rust with the `aarch64-linux-android` target, and the Android SDK (API 35, Build-Tools
35.0.0) with an NDK. This build was made with NDK 27.2.12479018:

```sh
export RUSTFLAGS="-C target-cpu=cortex-a55"
python3 tools/android_build.py --abi arm64-v8a --profile release --ndk-version 27.2.12479018
```

The APK is left in `.local/android/apk/arm64-v8a/horizon-android.apk`. The [build guide](docs/android.md) has the details; it
is the original project's, so it also covers devices and touch controls that this edition leaves aside.

**You need your own copy of Minecraft: Java Edition.** No game files are included.

**Do not use the in-app updater:** it still looks for the original project's releases, which are not this edition.

## Credits and license

- [Horizon](LICENSE), by Ludovic Marie and the Horizon contributors.
- [Horizon Android](https://github.com/GoyDevv/Horizon-Android), by GoyDevv, on which this edition is based. You can
  [sponsor their work](https://github.com/sponsors/GoyDevv).
- RG DS edition, by [mostazaniikkkk](https://github.com/mostazaniikkkk).

All of it under the [MIT License](LICENSE); parts by others keep their own licenses, listed in
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

Minecraft is a trademark of Mojang Synergies AB. This project is not affiliated with, endorsed by or associated with Mojang,
Microsoft or Anbernic.
