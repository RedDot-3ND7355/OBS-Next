# Benchmarks: OBS Next vs OBS Studio

The goal is a fair side-by-side comparison: the same scenes, the same
settings and the same machine, with one app running at a time.

## Setup (once)

1. In OBS Next, **Profile menu → Import from OBS Studio…**: import the
   scene collection and profile you use in OBS. Both apps then have the
   same scenes, sources, filters and output settings.
2. Check that the video settings match in both apps:
   - OBS: Settings → Video
   - OBS Next: Settings → Video
   - Match these: base (canvas) resolution, output resolution, frame rate,
     downscale filter, color space and range.
3. Use the same encoder in both. For example: NVENC H.264, the same bitrate,
   keyframes every 2 s.
4. Close everything else you can, such as browsers and game launchers. Keep
   any game or app you capture running the same way for both tests.
5. Only one app runs at a time. Quit OBS fully before testing OBS Next,
   and the other way round.

## The runs

Run each test for 60 seconds in each app. Wait about 10 seconds after
starting before you measure, so caches and the encoder can settle.

| # | Test | What it shows |
|---|------|---------------|
| 1 | Idle: the scene on Program, nothing recording | Composite cost |
| 2 | Recording to a file | Composite + encode |
| 3 | Recording + Studio Mode on (two scenes drawn) | Two canvases |
| 4 | Your heaviest scene (browser sources, filters) recording | Real use |
| 5 | Optional: streaming (to a test key or an unlisted stream) | Network path |

### OBS Next

Open **Stats** from the panel menu and press **Run benchmark (60 s)**. Keep
using the app as you normally would; the benchmark keeps sampling even if
you close the panel or minimize the window. Minimizing is fine, but
minimized OBS Next does less work, so compare like for like.

When it finishes, the Stats panel shows a summary, and **Open results**
shows the files. They're saved in `%APPDATA%\OBS-Next\benchmarks\`:

- `.csv` has one row per second.
- `.txt` has the summary.

The numbers:

- **Render time (CPU):** time on the CPU to build and submit a frame.
- **GPU time:** the frame's GPU work, from GPU timestamps. It isn't
  measured on every GPU.
- **Frame time:** the time between frames. At 60 fps the target is
  16.67 ms; the worst value shows stutter.
- **Late frames:** frames more than half a frame late.
- **Dropped (encoder):** frames the encoder couldn't keep up with.
- **CPU:** OBS Next's share of the whole machine, all cores together.
- **Memory:** OBS Next's peak memory use.

### OBS Studio

Open **Docks → Stats** and note these values after 60 seconds:

- **Average time to render frame:** compare it with Render time (CPU).
- **Frames missed due to rendering lag:** compare it with Late frames.
- **Skipped frames due to encoding lag:** compare it with Dropped (encoder).
- **CPU usage:** OBS shows its share of the whole machine, like OBS Next.
- **Memory usage**.

Reset the counters before each run with the Stats dock's **Reset** button.

### Both apps: GPU and system

For numbers that are measured the same way in both apps, use Task Manager:
go to Details, right-click a column header, choose **Select columns**, and
add *GPU* and *GPU engine*. Note the app's GPU % over the minute.
[PresentMon](https://github.com/GameTechDev/PresentMon) can do the same
over time. If you capture a game, also note the game's own fps in both
tests. That's often what matters most.

OBS Next also has a few parts that run in separate processes. Count them in
CPU, GPU and memory:

- the plugin host, `obs-next-plugin-host.exe`, which runs OBS plugin
  sources and OBS encoders
- `ffmpeg.exe`, which muxes, and encodes when using x264 or AV1

## Results template

| Test | App | Render ms (avg) | GPU % | CPU % | Memory MB | Missed / late | Dropped | Game fps |
|------|-----|-----------------|-------|-------|-----------|---------------|---------|----------|
| 1 | OBS Studio | | | | | | | |
| 1 | OBS Next   | | | | | | | |
| 2 | OBS Studio | | | | | | | |
| 2 | OBS Next   | | | | | | | |
| 3 | OBS Studio | | | | | | | |
| 3 | OBS Next   | | | | | | | |
| 4 | OBS Studio | | | | | | | |
| 4 | OBS Next   | | | | | | | |
