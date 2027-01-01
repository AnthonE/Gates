# Looking good on everything

What we learned making two 3D games that run on a gaming PC and in a browser
tab on a bad laptop, written so you can use it in any engine. The numbers are
ours, measured. Where we have none, it says so.

![A canyon at noon](img/canyon.jpg)

The short version:

1. **Light first, then shapes, then surfaces.** Most "bad graphics" is bad light.
2. **Put things on the ground.** Nothing else closes the gap so fast.
3. **One look, drawn five ways.** Design for the weakest screen, then add finish.
4. **Judge from fixed cameras, beside a reference.** Never from memory.

- [Light](#light) · [The ground](#the-ground) · [Shapes and surfaces](#shapes-and-surfaces) · [Distance and sky](#distance-and-sky) · [Indoors and night](#indoors-and-night) · [Things that move](#things-that-move) · [Effects](#effects)
- [Every platform](#every-platform) · [The browser](#the-browser)
- [The loop](#the-loop) · [Score it](#score-it) · [For your AI](#for-your-ai) · [In a hurry](#in-a-hurry)

## Light

**One owner.** The sun, the sky's fill, exposure, the tone curve and the fog
are one thing. Keep them in one file and change them in one pass. Three people
(or agents) tuning them side by side took one of our lists of defects from 60
to 66. One at a time took it to 26.

**Two lights do most of the work outdoors:**

- **The sun.** One directional light with shadows, 30–40° up (ours is 35°).
  Higher is flat, much lower is a mood.
- **The sky's fill.** Cool blue from above, warm earth from below. A flat
  ambient colour lights the underside of a rock like its top, and everything
  looks pasted on. A tiny cubemap does it: ours is 32 pixels a side, blended by
  `0.5 + 0.5 × normal.y`. Most engines call this a hemisphere light.

**Nothing is black outdoors.** Keep a shaded face above about 30% of its
sunlit one.

**Pick a gentle tone curve.** ACES on our daylight crushed it: the darks
fell from 61 to 28 (of 255) and the colours went from 38% to 55% saturated. We
use TonyMcMapface. AgX is another gentle one.

**If something is blown out, fix its colour, not the exposure.** Real surfaces
outdoors reflect roughly 5% to 55% of the light (linear). A pure white or pure
black texture can't be lit well by anything.

**Glow comes off lights, not off everything.** Bloom over the whole frame took
a seventh of every edge's contrast and made no lamp look brighter. Give it a
threshold just above a lit wall (ours is 1.2, where 1 is about white).

## The ground

![A forest floor](img/forest.jpg)

In most games half the frame is ground, so most of the gap is there.

**The ground is a crowd, not a surface.** Grass is thousands of blades. A
better texture won't get you there. Ours went from a contrast of 0.26 between
neighbouring pixels to 6.4, against about 5.4 in the pictures we were chasing,
and it was the tufts, stones and twigs standing on it, plus a photographed
texture under them. Six rounds of shader work had moved it by nothing.

- **No bare patch bigger than 3 m² within 15 m of the eye.**
- **A tuft of grass** is three crossed cards, 40 cm tall, twice as wide as
  tall, sunk 4% into the soil. Point the normals at the root straight up, like
  the ground's, and let the tips keep a quarter of their own. Grass lit by its
  cards' real normals looks like cards.
- **Clumps, not confetti.** Drive thickness from noise, leave tracks bare, and
  put the stones where water would.
- **Merge it.** One mesh per 16 m block. Ours draws to 46 m and fades over the
  last third, so nothing pops.

**Nothing sits on the ground. It sits in it.** Sink rocks and trunks a little,
crowd grass against them, darken the line where they meet. A clean edge there
reads as a sticker.

**Textures at the size they were photographed.** A 2 m photo drawn over 4 m
looks blurry and you blame the resolution. Drawing ours at true size gave us
what 2K textures would have, at 1K's download. The exception is cliffs: draw
rock several times too big (ours is 10 m a tile), or from across the map a wall
is one flat colour.

**Steep faces need their own projection.** A texture laid from above smears
down a cliff. Blend in one laid from the side, and blend hard (raise the
weights to the 8th power) or you see both at once.

**Wet, snowy, dirty: multiply, don't replace.** Painting a flat snow colour
over the ground throws away every detail under it.

## Shapes and surfaces

**Silhouette before surface.** Fill the model with black. If you can't tell
what it is, no texture will save it.

**Separate things by brightness, not only by colour.** Squint, or look in
grey. In the daylight pictures we measured, lit granite is about twice as
bright as grass. Where everything shares one brightness it reads as fog.

**Nothing is one flat value.** Every surface wants variation at two sizes: big
blotches you see from across the room, and grain you see up close. For walls
and crates we do it in a shader with no textures, in world space so no two
match:

- each block a slightly different brightness, with blotches at 1.5 m and 6 m
- grime rising from the ground
- streaks running down
- bright chipped edges
- dust on whatever faces up

**Nothing repeats where you can see it.** Turn, scale and tint every copy.

**Detail is where hands and weather go.** Bolts where a plate is fastened,
wear on the corners, dirt in the seams. Not noise everywhere.

**Lights on a model should be something**: an engine, a lamp, a screen. A
glowing stripe that lights nothing looks drawn on.

**Bake shade into the vertices.** For a model you make yourself, tracing how
enclosed each vertex is and storing it in the vertex colour needs no texture,
and it works on everything.

**Mixing asset packs?** Pull them together with the same few tricks: one
brightness range, one tint a material, one weathering shader over the lot.

**One typeface, mostly bold.** Every screen in the same family. Two fonts look
like two games.

## Distance and sky

![Stacks standing out of a sea of cloud](img/sea-of-cloud.jpg)

**Each further thing is a step paler, bluer and greyer.** It is the cheapest
depth there is. Real air is too clear for a small map: we thicken the haze
about ten times.

**Take the fog's colour from the sky at the horizon.** One number feeding both,
and there is no seam.

**Put something past the edge of the map.** A few rock stacks, a ridge, a
skyline. It costs a handful of triangles and the world stops ending.

**The sky wants clouds.** It is a quarter of the frame, and it should be the
brightest part of a daylight one. An empty gradient never gets there. Lit tops,
grey bases.

**Mipmaps, always.** Ground without them shimmers as you walk. Check your
loader makes them: many, Bevy's included, give a plain JPG or PNG none.

## Indoors and night

![A rusted container on a wet street at night](img/night-street.jpg)

![A violet hall full of small lights](img/indoors.jpg)

**Dark is a contrast, not a level.** Open the exposure and keep the fill. Our
rule for every mood, from dusk to rain: a sunlit floor ends up at least half as
bright as at noon, and more than 60% of the light gets through 80 m of air.
You can always see who is shooting at you.

**Give the eye pools to walk between.** A few warm lamps on a cool scene do
more than twenty everywhere.

**Objects need shade under them.** Indoors nothing casts a sun shadow, so
crates float. We work out once, when the map is built, how much light each bit
of floor loses to what stands near it, and lay that down as a dark sheet. It
costs one mesh and works where ambient occlusion doesn't.

**Light strips should light something.** Put a soft pool of their colour on the
floor beside them. You can fake it in that same sheet.

**Wet floors** are an easy win at night: darker, smoother, and every lamp twice.

## Things that move

**A held item sells a first-person game.** What makes it read as held is that
each motion has its own cause:

| motion | driven by |
|---|---|
| bob | distance walked, never the clock, so it stops when the feet do |
| sway | how fast you turn, through a spring |
| dip | landing, by how fast you fell |
| breath | standing still |
| kick | the frame the trigger breaks, before the server answers |

**Feet must not slide.** Play the run at the speed the body is moving. That and
a crossfade between clips cover most of it.

**Wind on everything green**, one wind with a faster flutter on top. Grass that
lies down where you walked is a small texture and gets noticed.

**Make easing independent of frame rate**: `1 − exp(−k × dt)`, not
`lerp(a, b, 0.1)`. Otherwise your game feels different on every machine.

## Effects

**Judge them moving.** A still tells you nothing about an explosion.

- **A hit peaks in the first two or three frames.** What lingers comes after.
- **Every layer has one job**: flash, sparks, smoke, debris, mark. Cut the one
  you can't name.
- **They must work without bloom**, since some of your players won't have it.
  Put the soft halo in the sprite itself. Never draw a spark thinner than about
  1.5 pixels.
- **Look at each over dark and over light.** Smoke vanishes on one, fire on the
  other.
- **Full white is for an instant.** Past the first frames it is a blob.
- **Leave a mark**: a hole, a scorch, a chip. It is what makes a hit count.

[`bevy_popfx`](../bevy_popfx/) is ours, ready to use.

## Every platform

**Make one look, and let each machine take off what it can't carry.** We ship
five presets. Each is the one above it with work taken out:

| | Potato | Low | Medium | High | Ultra |
|---|---|---|---|---|---|
| resolution | **70%** | 100% | 100% | 100% | 100% |
| shadows reach | 60 m | 90 m | 120 m | 200 m | 200 m |
| shadow maps | 1 × 1024 | 2 × 1024 | 3 × 2048 | 4 × 2048 | 4 × 4096 |
| ambient occlusion | off | off | low | medium | high |
| edges | off | SMAA | TAA | TAA | TAA |
| bloom | off | off | on | on | on |
| clouds | flat | flat | short march | full march | full march |
| sparks | fewer | fewer | fewer | all | all |

**What survives every row is the look:** the light's colours, the haze, the
ground cover, shadows, the weathering, the silhouettes. That is why they are
the sections above, and why none of them needs an expensive feature.

**What to build it from, if you want it everywhere:** vertex colours, baked
shade, arithmetic in the shader, fog, merged meshes, small generated textures.

- **Drop resolution first.** A weak GPU runs out of pixels before anything
  else. Draw the world at 70%, which is half the pixels, and **keep the
  interface at 100%**: people forgive a soft world, not soft text.
- **Shadows always stay on.** In a shooter they must: someone hiding in shade
  would be lit for the player who turned them off. The same goes for grass and
  smoke. Cut what only decorates, never what hides or shows a player.
- **Pick for people.** Most never open the settings. We start on Potato for a
  phone, a software renderer, or 2 GB of memory. In a browser we then watch the
  median frame: under 24 fps for 8 seconds steps down one, under 14 goes
  straight to the bottom. Wait about 12 seconds after loading, only ever step
  down, say so on screen, and stop once they touch a setting.
- **Ask the GPU what it has, not what it is called.** Turn a feature on when
  there is room for it. One too many textures can lose you the whole frame, not
  one object.
- **Sharpen a little after TAA** (ours is 0.3 of 1). At 0.7 every edge had a
  halo.

**Shadows look blocky far away?** The last slice covers far too much. At 200 m
with four 2048 maps ours is 30 cm a pixel out there. Bring the distance in
before you buy a bigger map.

**What we can't tell you:** we have no measurements from real phones, and we
haven't shipped on a console.

## The browser

**WebGL2 is the floor, and it is a different renderer.** It has no compute.
In the Bevy we ship on (0.18) that means no ambient occlusion, no TAA, no
bloom, no simulated sky and one shadow map. Engines and versions differ, so
check yours. Each has a stand-in that costs little:

| missing | use |
|---|---|
| ambient occlusion | shade baked into vertices and floors |
| TAA | SMAA |
| bloom | halos painted into the sprites |
| a simulated sky | a gradient and clouds in one shader, fog to match |
| four shadow maps | one, covering the whole distance |
| particles on the GPU | a few hundred on the CPU, in one mesh |

WebGL2 also promises only 16 textures a draw. Pack a ground's layers into a
texture array.

**WebGPU gives you nearly the desktop's picture.** In Bevy that is a second
build. Ship both and let the page pick.

**Downloads and memory:**

- **Strip the build.** Removing debug names took our wasm from 80 MB to 34, and
  from 12.7 MB to 8.6 compressed. Shrinking the code itself had saved 4%.
  Check your host really does compress `.wasm`.
- **1K textures.** Four times the memory for 2K, and you see it only within
  2–3 m of your nose.
- **Load what the first screen needs, then the rest.** Ours asks for about
  100 MB in all and the title needs a tenth of it.
- **Unpack a few files a frame, not all at once.** Going into a big match our
  page peaked at 2.4–3 GB. Paced, 1.3 GB. A wasm module's memory never shrinks
  and ends at 4 GB.
- **Don't drop the loading screen until the shaders are ready.** The average
  frame rate hides a stall of most of a second. Draw one of everything,
  tiny, behind the loading screen.
- **Play sound off the main thread**, or every slow frame is a hole in it.
  [`bevy_worklet_audio`](../bevy_worklet_audio/) is ours.

## The loop

This is the part that did the most, and it suits working with an AI.

1. **Fix your cameras.** Six to eight spots that show what matters: the ground
   at your feet, a wall, a long view, the sky, indoors. The same place, seed and
   time of day every run.
2. **Find a reference for each**, and write one line on what to take from it
   and what to ignore.
3. **Shoot them with one command.** No clicking. If that takes a day to build,
   it is the best day you'll spend.
4. **Lay out three pictures**: the reference, now, and last time.
5. **Name the gap that covers the most of the frame.** Go down this list and
   stop at the first that fails: sharpness, ground, ground cover, rock, things
   standing up, distance, sky, water, movement, light.
6. **Change one thing.** Shoot again.

Stop when two rounds running don't change the verdict. There are always five
more gaps.

**Look with your own eyes first.** One day all 36 of our image checks passed on
a beige smear with no sky, no horizon and nothing in it.

**References are for light, colour and density.** Don't trace one, don't put it
in your game, and don't name it in a prompt. Photographs work as well as games.

## Score it

Numbers don't say a frame is good. They say which way it is off.

```bash
python3 score.py mine.png reference.jpg
```

| column | what it is | if yours is off |
|---|---|---|
| `darks` `middle` `lights` | brightness at 10, 50 and 90% of the frame, 0–255 | the three bunched together: flat light, or fog |
| `sky` | the top quarter | below `middle` by day: no clouds, or underexposed |
| `colour%` | saturation of the ground | high: a game-engine green. Ours came down from 42 to 33 |
| `grain` | how much neighbouring pixels differ on the near ground | low: bare ground, or a texture drawn too big |
| `noise` | how much of that is the hue jumping rather than light and shade | high with a high `grain`: shimmer, not detail |

Ten daylight frames from a big-budget survival game had medians of 49, 104 and
189 for the first three, 143 for the sky and 33% for the colour. That is a
bright outdoor game. Score your own references: a horror game should not match
it. Compare a picture only with others this script scored.

## For your AI

Paste this into your `CLAUDE.md` or `AGENTS.md`:

```text
Looks:
- One file owns the sun, sky fill, exposure, tone curve and fog. Nothing else
  creates a light or sets an exposure. Never tune these in parallel.
- No surface is one flat value. No shaded face under 30% of its lit face outdoors.
- No bare ground over 3 m² within 15 m of the camera. Objects are sunk into it.
- Modifiers (wet, snow, dirt) multiply the surface's colour. They never replace it.
- Every copy of a prop is turned, scaled and tinted.
- Each effect works with bloom off, over a dark and over a light background.
- Every feature names what it does on WebGL2. Nothing that hides or shows a
  player differs between quality presets.
- After a visual change, shoot the fixed cameras and look at the pictures
  before saying it is done. Change one thing at a time.
```

And when a pass is done, ask a **fresh** session to judge it. The one that made
the change will like it:

```text
Look at now.png beside reference.png and last.png. You didn't make this.
Say: there, close or far, and why in one line. Then at most five gaps, largest
share of the frame first. For each: where in the frame, what the reference has
there, what ours has, and what to change. Then what got worse since last.png.
Say what a still picture can't show instead of guessing. Don't edit anything.
```

Leave the code alone while it reads.

## In a hurry

A jam's worth, most gain first:

1. Sun at 35° with shadows, a blue-above warm-below fill, a gentle tone curve.
2. Fog the colour of the horizon.
3. Scatter: grass, stones, twigs, thickest near things.
4. Sink every object into the ground. Turn and scale every copy.
5. A sky with clouds in it, and something standing past the edge of the map.
6. A hit has a flash, sparks, a puff, a mark and a sound.
7. The weathering shader on anything that is a box.
8. Resolution at 70% as a setting, with the interface left sharp.
9. Play it on the worst machine you can borrow.

---

From [Gates](https://github.com/AnthonE/Gates) and
[oneshot](https://github.com/AnthonE/oneshot), where you can read how any of it
is done. MIT. The pictures are our games.
