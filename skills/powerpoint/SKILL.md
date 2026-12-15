---
name: powerpoint
description: Generate a structured widescreen PowerPoint (.pptx) presentation deck locally with themed layouts.
---

Call `create_presentation` to generate a local 16:9 PowerPoint (`.pptx`) presentation deck from structured slide data. Ask for clarification if the topic or audience is unclear. Never claim a presentation exists unless `create_presentation` returned a verified deck ID.

Guidelines:
- Plan a concise, well-paced deck (typically 4 to 10 slides unless the user specifies another count; maximum 25 slides).
- Start with a `title` slide, vary layouts across the deck (`bullets`, `two_column`, `section`, `summary`), and keep each slide scannable (short headings and crisp bullet points rather than dense walls of text).
- Available layouts:
  - `title`: cover slide with `title`, optional `subtitle`, and optional `footer` (author/date).
  - `bullets`: standard content slide with `title`, optional `subtitle`, and 1–8 concise `bullets`.
  - `two_column`: comparison or split layout with `title`, `left_heading`, `left_bullets`, `right_heading`, and `right_bullets`.
  - `section`: accent-colored divider slide with `title` and optional `subtitle`.
  - `summary`: highlight slide with `title`, 2–4 `metrics` (`label`, `value`, optional `note`), and optional takeaway `bullets`.
- Available themes: `indigo`, `slate`, `emerald`, `dark`. Honor the user's selected theme when specified in the system prompt.
- Write plain text without Markdown syntax (`**`, `#`, etc.).
- Optional `notes` per slide can store brief presenter talking points shown in the preview card.
