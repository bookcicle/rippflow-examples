# Configuration reference

Every input JSON object overrides config.json. Inputs are trusted local configuration. Never use a manifest supplied by a recording or a model.

| Field | Behavior |
|---|---|
| project | Required run directory ID, 1–64 letters, digits, underscores or hyphens. |
| file, files | One path or an ordered array of paths and/or objects with path and track. MKV, MOV and MP4 with at least one audio stream. |
| track | Zero-based audio ordinal. Set separately per source when needed. Inspect with ffprobe -v error -show_streams "take.mkv". |
| language, model, device | en, base.en and auto. Auto attempts CUDA with cuBLAS 12 and cuDNN 9, then CPU int8. Set cpu to skip CUDA. Preload another faster-whisper model using the README download command with its name substituted. |
| threads | 1–32 CPU threads requested per heavy decoder or Whisper model. Tesseract uses one. Choose a lower value to reduce contention. |
| pauseMs | Minimum pause, default 2200. Retain 300 ms on each side. |
| sampleMs, sceneDelta | Default 12000 ms interval and mean grayscale change above 32 on a 160×90 frame. Scene checks approximately every 450 ms. |
| webcam | Optional normalized [left, top, width, height]. OCR text inside is weak evidence of obstruction. |
| ocr, forceProxy | OCR defaults on when installed. Set forceProxy true and rerun if H.264 stream copy fails browser playback. |
| provider, llm | ollama uses the installed local llama3:instruct tag at 127.0.0.1 port 11434. Set llm to another exact local tag from ollama list, or provider to rules for deterministic offline checks. The model must support structured JSON. No paid or external adapter. |
| maxUSD, timeout | Zero external spend under any nonnegative ceiling. Negative budgets rejected. Socket timeout in seconds per request, including queued inference. Usage in review JSON reflects actual calls, cache hits incur no new tokens. |
| version, docs | Demonstrated release string and explicitly selected read-only local text files. Put the most relevant excerpt first. Technical prompt uses up to 3500 characters of the first file. Omit sensitive information. |
| eventModel, eventLabels | Optional trusted local ONNX YAMNet export accepting float32 waveform [15600] at 16 kHz, first output frame scores, plus JSON array of matching class names. Failures are reported and signal checks continue. |
| visionModel, visionLimit | Optional local Ollama vision tag. Explicitly enabling this sends up to four sampled images per recording to that loopback service. Only allowlisted labels are retained. Leave null for local OCR alone. |
| title | Title seed for draft copy. |

Edit terms.json for literal case-insensitive corrections. Check the original before accepting terminology. Edit one role in prompts.json and rerun the same input. Unchanged successful batches are reused. For a new role add its prompt, role list entry, service binding, project artifact, workflow dependencies matching delivery and a consolidate prerequisite. Update test invocation counts and validate before running.

The local server assumes a trusted loopback Ollama installation with local weights. Never point it at a relay. Do not edit the project configuration during execution. Cache keys use model names. Use a new tag for replacement weights.

## Privacy review

With OCR enabled the visual handler checks sampled scenes and runs a second local grayscale pass every sampleMs. It preserves up to 1920×1080 source detail before enlarging text 2× and runs up to four Tesseract workers, bounded by threads. Both cache keys include the detector patterns. Structured evidence includes address formats, credential-like values, private infrastructure identifiers and labeled customer IDs. Standalone icons, @ symbols and generic labels do not establish exposure. Only category, timing and heuristic confidence enter the OCR report. The thumbnail images and video remain private. If Tesseract is missing the report says ocr false. Sampling cannot certify an entire recording.

The optional ignored file runs/<project>/privacy.local.json is an array of manual review observations. Each needs source, sha256 from the manifest, integer start and end in source milliseconds, priority, a sanitized reason and region description. An optional confirms field names a detected category. For P0 notes, matching sample instants within the same source interval count as supporting evidence for one BLUR proposal. The complete sample log stays in visual-analysis.json. Mismatched source hashes or out-of-range times fail consolidation. Manual observations stay separate from AI prompts.

Open http://127.0.0.1:8765/#privacy after starting the review server. Check moving regions before accepting. Multiple BLUR instructions can overlap. Conflicting operations still require resolution. Refresh any older browser tab after the run. Approval never modifies footage.

A positioned manual BLUR note adds boxes, an array of [startMs, endMs, x, y, width, height] in source pixels from the top left. Use even coordinates and even dimensions at least 16 pixels wide and high. The union of the timed rectangles must cover the whole approved interval. Split moving windows into overlapping timed boxes. There is no automatic object tracking. Refresh the review workflow after changing mask geometry. Changing a proposal revision requires fresh approval.

## Source-bound editorial cuts

Place a private JSON array at runs/<project>/cuts.local.json. Each object needs source, sha256 from the manifest, integer start and end milliseconds and a reason. Run the same review workflow. It rejects mismatched hashes, invalid bounds and word splits. The editorial filter uses reviewer editorial. The summary in edits/editorial.json contains IDs, savedMs and duration. Changing proposals archives prior decisions and requires fresh approval. Keep the original media and subtitles for reference.
