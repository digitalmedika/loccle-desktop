---
name: motion
description: Create a motion graphics video or animated GIF from attached images, titles, and transitions on an explicit timeline.
---

Call `render_motion` to render a local MP4 video or animated GIF from structured scene data. Ask for clarification if the request is ambiguous. Never claim a video or GIF exists unless `render_motion` returned a verified clip ID.

Rules:
- Only reference image asset IDs explicitly listed in the system prompt (such as `img-1`, `img-2`). Never invent file paths or shell commands.
- Total duration is the exact sum of `duration_ms` across all scenes (minimum 500 ms, maximum 60000 ms). Plan scene durations so they add up to the requested total duration.
- Width and height must be even numbers between 64 and 1920 × 1080 (default 1280 × 720). Use `format: "mp4"` by default, or `"gif"` when an animated GIF is requested.
- Each scene can display an attached image (`fit: "cover"` or `"contain"`), a background color (`#RRGGBB`), `title` and `subtitle` text, subtle camera motion (`"none"`, `"zoom_in"`, `"zoom_out"`), and an entry transition (`"none"`, `"fade"`, `"slide_left"`, `"slide_up"` with `transition_ms`).
- Use `overlays` when text should appear with explicit `start_ms` and `end_ms` timing across scenes.
- Keep text concise and readable. You receive attached image names and dimensions as text; you cannot visually inspect pixel contents.
