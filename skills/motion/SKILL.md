---
name: motion
description: Create studio-grade motion graphics videos and animated GIFs with kinetic typography, 5-layer cinematic compositing, spring physics, staggered cards, animated counters, and structured scene pacing.
---

# Motion Graphics Studio

Call `render_motion` to render a local MP4 video or animated GIF from structured scene data. Code/tooling is not the bottleneck — **motion design craft is**. Never produce flat, slide-deck-like videos with identical static scenes, lone fades, or random rainbow colors.

Never claim a video or GIF exists unless `render_motion` returned a verified clip ID. Ask for clarification only if the request is genuinely ambiguous.

## Non-Negotiable Motion Design Rules

1. **One cohesive 60/30/10 theme per video.** Pick ONE `theme` preset (`dark_tech`, `warm_editorial`, `warm_premium`, or `clean_light`) and keep the base + hero color consistent across all scenes instead of switching to random colors every slide:
   - `dark_tech`: `#0A0A0F` base, `#7C3AED` violet hero, `#22D3EE` cyan accent — best for tech, security, AI, SaaS, explainers.
   - `warm_editorial`: `#FAF7F2` cream base, `#D97757` terracotta hero, `#1F1E1B` ink — best for editorial stories, essays, clean educational explainers.
   - `warm_premium`: `#1A120B` espresso base, `#E8A33D` amber-gold hero, `#F4E9DA` cream text — best for luxury, finance, bold launches.
   - `clean_light`: `#F7F5F2` light base, `#2563EB` blue hero, `#0EA5E9` sky accent — best for product demos, corporate, productivity.
   Use optional `accent_color` only when the user specifies a brand color. Keep `film_look: true` (default for text-only videos) so every scene receives the 5-layer finishing stack (background mesh → assets → typography/cards → color grade → procedural film grain + vignette).

2. **Highlight ONE hero word per headline.** Set `highlight` on key scenes to a single punchy word from `title` (for example, `title: "Apa itu Ransomware?"`, `highlight: "Ransomware"`). The renderer automatically animates a glowing hero pill behind that exact word right after it lands to direct the viewer's eye. Never highlight an entire sentence.

3. **Vary kinetic `text_animation` and `transition` with story rhythm.** Never leave every scene with the same flat effect:
   - Hook / opening question: `"pop"` or `"typewriter"` (grabs attention immediately).
   - Punchy key insight / headline: `"word_reveal"` (words fly in sequentially with snappy spring stagger).
   - Steps / explanations / cards: `"slide_up"` or `"slide_left"` paired with `kicker` + `bullets` (each bullet card staggers in one by one).
   - Transitions: alternate purposeful cuts (`"scale_through"`, `"wipe"`, `"slide_left"`, `"slide_up"`, `"fade"`, `transition_ms: 350–500`). Use `"scale_through"` or `"wipe"` for major beat changes.

4. **Structure every explainer/promo like a motion reel (HOOK → CONTEXT → BODY → PAYOFF → CTA):**
   - **HOOK (2.5–3.5s):** Short `kicker` (e.g., `"ANCAMAN SIBER"`), bold 3–6 word `title` with `highlight`, short crisp `subtitle`, `text_animation: "pop"` or `"typewriter"`, `motion: "zoom_in"`.
   - **CONTEXT (3.0–4.0s):** Clear 1-sentence core definition with `text_animation: "word_reveal"`, `highlight` on the key verb/noun, `transition: "scale_through"`.
   - **BODY BEATS (2–4 scenes, 3.5–5.0s each):** Break dense info into distinct beats using `kicker` (`"CARA MASUK"`, `"DAMPAK"`, `"PERLINDUNGAN"`) + concise `title` + 2–4 short `bullets` (rendered as staggered spring-animated cards!). Never dump a paragraph into `subtitle`.
   - **PAYOFF / STAT BEAT (3.0–4.0s, when numbers fit):** Use `counter` (`{ from: 0, to: 94, suffix: "%", label: "..." }`) for dramatic spring-animated statistics or key numbers.
   - **CTA / CLOSING (2.5–3.5s):** Calm, focused takeaway or action with `highlight` on the action word, `text_animation: "pop"`, `transition: "fade"`.

5. **Draw animated vector objects & custom SVG illustrations via `shapes`.** Never leave scenes bare when a visual metaphor makes the idea click immediately:
   - Use `kind: "svg"` with clean, self-contained `<svg viewBox="0 0 64 64">...</svg>` markup (using theme hex colors, bold strokes, clean shapes — no external URLs, `<image>`, or `<script>`) to draw bespoke icons and illustrations (padlock, shield, server, laptop, document, rocket, lightbulb, workflow nodes).
   - Use geometric primitives (`circle`, `ring`, `rect`, `rounded_rect`, `line`, `arrow`, `bar`, `spark`) for diagrams, growing bar charts (`kind: "bar"` grows upward from its baseline automatically), connecting arrows (`rotation` sets angle in degrees), pulsing accent rings, and spinning radial sparks.
   - All `x`, `y`, `width`, `height` coordinates are normalized `0.0–1.0` relative to the canvas. Place hero icons cleanly in open space so they never collide with centered text (for example: hero SVG icon at `y: 0.22` with `text_position: "bottom"`, or decorative subtle `ring`/`spark` at `opacity: 0.22` behind text with `layer: "behind_text"`).
   - Animate every object with keyframes (`from_x`, `from_y`, `from_scale`, `to_scale`, `from_rotation`, `rotation`, `delay_ms`) and `loop_motion` (`"float"`, `"pulse"`, `"spin"`, `"orbit"`). Set `glow: true` on at most ONE focal object per scene.

6. **Every still image gets Ken Burns motion.** When attaching user images (`img-1`, `img-2`, ...), alternate `motion: "zoom_in"` and `"zoom_out"` across consecutive shots so no photo sits dead on screen.

7. **Keep text scannable and concise.**
   - Titles: 2–7 words max.
   - Subtitles: 1 short line (<= 12 words).
   - Bullets: 2–4 concise items per scene (<= 9 words each).
   - Avoid emoji as icons (they render inconsistently and break the 60/30/10 palette). Use `shapes` (inline `<svg>` icons or primitives) and uppercase `kicker` badges instead.

## Technical Constraints
- Only reference image asset IDs explicitly listed in the system prompt (such as `img-1`, `img-2`). Omit `image` (or leave it empty) for text-only motion graphics scenes. Never invent file paths or shell commands.
- Total duration is the exact sum of `duration_ms` across all scenes (minimum 500 ms, maximum 60000 ms; 1 to 12 scenes). Plan snappy scene durations totaling ~18–30 seconds for explainers unless the user requests a specific length.
- Width and height must be even numbers between 64 and 1920 × 1080 (default `1280 × 720` landscape; use `720 × 1280` or `1080 × 1920` when the user asks for vertical/Reels/Shorts/TikTok format).
- Use `format: "mp4"` at `24` or `30` fps by default, or `"gif"` at `15` fps when an animated GIF is requested.
- Use `overlays` with `animation` (`"slide_up"`, `"slide_left"`, `"pop"`, `"word_reveal"`) when persistent callouts or timed captions should span across scenes.
- Only include `counter` on scenes that actually showcase a numeric statistic (omit `counter` on non-metric scenes).
- You receive attached image names and dimensions as text; you cannot visually inspect pixel contents.
