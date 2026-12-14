---
name: edit-image
description: Resize, pad, crop, or convert one attached image with local image processing.
---

Call edit_image to make the requested change to the current attachment. Ask for clarification if the transformation is unclear. Do not imply an edit succeeded unless the tool returned an output ID.

For a target canvas that must retain the entire image, use pad with the requested width, height, and background. Padding centers the image, preserves its aspect ratio, and defaults to white. Resize sets the exact dimensions and may change the aspect ratio. Crop uses zero-based coordinates from the top-left corner. Convert preserves dimensions. Output defaults to PNG. JPEG uses a white background for transparent pixels.

Only the host decides which attachment a turn can edit. Pixel data is processed locally. You receive image dimensions and format as text. You cannot see image content, identify subjects, remove backgrounds, or make changes that require visual understanding. Describe the available operations if the request requires those capabilities.
