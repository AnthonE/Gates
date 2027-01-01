# Plugins, and how to look good

Bits of our games anyone can use. The plugins are for Bevy 0.20, the guide for
any engine. MIT.

| | |
|---|---|
| [Looking good on everything](looks/) | how to make a 3D game look great from a gaming PC to a browser tab, with the numbers, a screenshot scorer and prompts for your AI |
| [`bevy_popfx`](bevy_popfx/) | explosions, sparks, smoke and splashes in one line; no art files, runs on WebGL2 |
| [`bevy_worklet_audio`](bevy_worklet_audio/) | sound that keeps playing when a frame is slow, in the browser too |

Copy the plugin's folder into your project (not by git: this repo is huge):

```toml
[dependencies]
bevy_popfx = { path = "bevy_popfx" }
```

Try both on one page: `demo/build_web.sh`, then serve `target/web`.

These are their own workspace: the game is on an older Bevy and none of this
is in its build. `sync.sh` copies in the files the games own.
