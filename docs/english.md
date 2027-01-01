# RePlay for Windows

[Download 1.0 for x64](https://github.com/r1skme/RePlay/releases/download/v1.0/RePlay-Setup-1.0.exe) · [Portable ZIP](https://github.com/r1skme/RePlay/releases/download/v1.0/RePlay-1.0-portable.zip) · [14-second video](https://github.com/r1skme/RePlay/releases/download/v1.0/RePlay-Guide.mp4) · [Русский](../README.md)

![RePlay home](screens/home-en.png)

RePlay is a native Windows recorder and editor built with Rust and Direct3D 11. Record an app, a region or multiple displays, and save recent gameplay after it happens. The interface supports English and Russian. Unpack the entire portable archive to keep settings in a local `data` folder. The Windows builds are unsigned.

## Capture

- Choose the source above the timer. Pick several displays for one recording per screen. Pause or finish a single recording independently. Audio track settings are shared across screens.
- **Ctrl+F9** starts or ends a recording. **Ctrl+M** shows the compact controller. Close the main window to keep recording in the tray. Choose Exit from the tray to stop the recorder.
- Turn on replay before the moment you want to keep. With a 20-minute history, the next minute replaces the oldest minute. **Ctrl+F10** saves all available history up to your limit. **Ctrl+Shift+F10** saves a shorter interval from the same history. Limited storage or a recent start can mean less history is available.
- **Ctrl+Shift+F12** opens the region picker. Use the bottom toolbar to mark up an image. Pin a reference, capture a scrolling page, compare two pictures or record a GIF. OCR availability depends on Windows language support.

<p align="center">
<img src="screens/annotate-extras.png" width="49%" alt="Screenshot tools">
<img src="screens/images-compare.png" width="49%" alt="Image comparison">
</p>

## Edit

For tutorials, capture cursor data separately in Video settings. Keep `.replay-cursor` beside the original. Review suggested zooms, adjust the path and highlight clicks. [Open the sample project](https://github.com/r1skme/RePlay/releases/download/v1.0/RePlay-Guide-Project.zip) by extracting all the files into one folder and opening the `.replay.json` file.

![Editor and timeline](screens/editor-en.png)

Split with **S**, trim with **I** and **O**, freeze with **F**, and animate a layer with **V**. Add a second video, import SRT captions, record the session with separate audio tracks or mix a voice-over file with automatic background ducking. Save the project with **Ctrl+S** and keep all source media. Use **Ctrl+E** to export and **Ctrl+J** to open the queue.

<p align="center">
<img src="screens/editor-dub.png" width="49%" alt="Voice-over settings">
<img src="screens/editor-captions.png" width="49%" alt="Caption controls">
</p>

## Technical notes

NVIDIA, AMD and Intel hardware encoding depends on the GPU, driver and selected format. Capture settings allow up to 16K, 500 FPS and 24 hours of history. Actual modes and throughput depend on hardware. [Performance measurements](performance.md) cover one NVIDIA system. Optional game events, the local API and Discord are configured separately.

[Build](build.md) · [License](../LICENSE) · [Dependency notices](../licenses/) · [FFmpeg source](https://github.com/r1skme/RePlay/releases/download/v1.0/ffmpeg-8.1.4.tar.xz)
