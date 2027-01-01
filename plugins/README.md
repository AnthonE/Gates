# Plugins

Bits of our games as Bevy plugins anyone can use. Bevy 0.20, MIT.

| | |
|---|---|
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
