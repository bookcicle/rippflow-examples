# Rippflow video editor

<!-- catalog:start -->
[All guides](../../examples/README.md#all-guides) · [By capability](../../README.md#explore-by-capability) · **Advanced** · 30+ min · Local walkthrough

**Goal** — Produce a private MP4 and draft description.

**Flow** — Record → transcribe → review → export

**Requirements** — Linux · Python 3.13 · FFmpeg · local model

**Validate the configuration** from the repository root

```sh
(cd examples/video-editor && rippflow validate --project rippflow.yaml --json)
```

**Try changing it** — Adjust pauseMs in config.json and try a fresh project.

**Next** — [Process video segments](../../examples/media/README.md)
<!-- catalog:end -->

Local editorial review for OBS. Rippflow drives ten phases. A separate local Rippflow workflow can render human-approved cuts, trims and blurs. No automatic publishing, upload, accounts or remote deployment.

```mermaid
flowchart LR
  A[Raw recording] --> B[Transcribe and inspect]
  B --> C[Suggest cuts and masks]
  C --> D[Render and verify]
  C --> E[Local review]
  E --> D
  D --> F[Edited video and YouTube drafts]
```

## Quick start

This MIT-licensed workflow uses native Python and FFmpeg on Linux. It requires local filesystem access. Cloud parity would require WASM handlers and a separate media worker.

```sh
git clone https://github.com/bookcicle/rippflow-examples.git ~/Projects/rippflow-examples
cd ~/Projects/rippflow-examples/examples/video-editor
```

Complete the [setup](#fedora-setup), then [test with synthetic media](TESTING.md) before enabling the watcher. Install ImageMagick 7 with SVG support for thumbnails. Review the final recording and companion files before publishing. OCR and notification detection can miss sensitive content. Keep recordings, run data, logs and local overrides out of Git.

## Moving an existing installation

Let the current job finish and stop the user service before switching directories.
Keep the original checkout for its private runs and local overrides. Create a fresh
environment in the new directory, review your settings and test synthetic media.
Reinstall the service file below, reload systemd and start the service again.
Skip the baseline creation command. The watcher reuses the existing queue and
video directories. To roll back, stop the watcher and reinstall the previous unit.

## Automatic local processing

The user service rippflow-video-editor.service checks ~/Videos/Rippflow/Raw
every ten seconds when idle. Drop a new MP4, MKV or MOV directly into Raw.
The file must be regular, closed for writing, unchanged for 30 seconds and
readable by ffprobe. Hidden files, symlinks and subdirectories are ignored.
Matching MKV/MP4 pairs are compared by stem, duration and compressed stream
hashes. The MP4 wins when both arrive together. A delayed matching remux
is skipped while the first recording is still in Raw. Replacing a file or
removing and reintroducing it can trigger another run.

One job runs at a time. The watcher supplies an explicit source to process-video,
which runs the review and export in Rippflow. Outputs appear in
~/Videos/Rippflow/Edited. Nothing is published. User login starts the service.
Files left in Raw during downtime are picked up when it resumes. The queue
and per-run logs are in ~/.local/state/rippflow-video-editor. The watcher
retries a failed job once after two minutes. Inspect failed runs before using
the manual command below. An interrupted launch can be retried on restart.

Check status, follow live events, disable or resume with these commands.

```sh
systemctl --user status rippflow-video-editor
journalctl --user -fu rippflow-video-editor
systemctl --user disable --now rippflow-video-editor
systemctl --user enable --now rippflow-video-editor
```

For a fresh installation use the project location ~/Projects/rippflow-examples/examples/video-editor,
install lsof and the existing media dependencies, and confirm rippflow is in
~/.local/bin or /usr/bin. Snapshot only the initial folder contents once before
starting the service. Never reset a working queue to install an update.

```sh
cd ~/Projects/rippflow-examples/examples/video-editor
mkdir -p ~/.config/systemd/user ~/Videos/Rippflow/Raw
python3 -c 'import watch_raw as w; w.os.umask(0o077); w.STATE.mkdir(parents=True,exist_ok=True); (w.STATE/"baseline.json").open("x").write(w.json.dumps(w.scan(w.RAW)))'
install -m 644 rippflow-video-editor.service ~/.config/systemd/user/
systemctl --user daemon-reload
systemctl --user enable --now rippflow-video-editor
```

## Start manually

For a deliberate rerun or sources outside Raw, explicitly select paths in playback order.

```sh
cd ~/Projects/rippflow-examples/examples/video-editor
./process-video "$HOME/Videos/Rippflow/Raw/Take one.mkv"
```

The launcher prints the project ID and review command. It runs Rippflow locally with config.json defaults. After analysis the launcher automatically runs the Rippflow export workflow. Open the MP4 shown on the Watch line. Each source gets a private ~/Videos/Rippflow/Edited/<original-name>-edited.mp4. Repeats add -2, -3 and so on. The verified master remains in runs/<project>/output/renders/<job>/. Raw and Published stay untouched. There is no upload. Add --review-only to skip export.

To regenerate after review, run `.env13/bin/python export-video PROJECT_ID`. Approved CUT and TRIM decisions take precedence as a set. With none approved, the exporter uses pending balanced cuts and trims, excluding rejections. It blurs localized text regions on the original timeline. Reject confirmed false positives in review. An unresolved P0 alert without a position stops export for review. Moving text may need multiple regions. Sampled OCR can miss exposures. Check the copy before sharing. Other suggestions such as zoom and speed changes remain advisory.

The automatic copy leaves approvals unchanged. The separate dashboard renderer below still exports only approved edits. Stale decisions, invalid cut boundaries or missing verification stop automatic export. Resolve conflicts in review and rerun export-video. Ignore partial files.

## New project

Save a private job as episode.local.json. Change the project ID whenever you change recordings, order or tracks. Paths are relative to the project root or start with / or ~/.

```json
{"project":"episode","files":[{"path":"~/Videos/Rippflow/Raw/Take one.mkv","track":0},"~/Videos/Rippflow/Raw/Take two.mov"]}
```

Use a single "file" instead of "files" for one source. Missing or blank selections fail before ingest. The workflow never searches the recording folder.

```sh
rippflow run --project rippflow.yaml --input episode.local.json --timeout-seconds 3600 --json >episode.log
.env13/bin/python serve.py episode
```

Watch runs/episode/output/metrics for completed phases. Inspect episode.log for the terminal status, phase or callback failures and runs/*-error.log for worker diagnostics. Fix the cause and repeat the same command. Wait for detached workers to exit before changing inputs. Only run one workflow per ID at a time. READY signals durable review availability. Reopening the page requires only the server.

## Review

Search narration and click to seek. Set context seconds, then preview a suggestion. The player follows the selected source. Select a profile and uncheck Show outside profile to narrow the list. Estimates include pending profile cuts and all approved cuts. Review all P0 flags across profiles. Enter source milliseconds and comments, then Save, Approve, Reject or Reset. Wait for Saved locally. Conflicting approvals are refused. Separate blur masks may overlap. Export approved downloads the current JSON. Approval means an edit is requested. It never certifies that sensitive material has been removed.

Find the manifest, summary, run report, transcript and subtitles, analysis, four reviews, edits, review proxies and contact sheets, and publishing drafts under runs/<project>/output. Keep this entire directory and .cache private. Raw transcripts and screenshots can contain secrets.

## Fedora setup

Tested on Fedora 45 with Rippflow 0.1.31 already installed. Install Python 3.13, ffprobe and an FFmpeg build with AAC and libx264, Tesseract English, espeak-ng for fixtures, Chrome for browser tests and optional Ollama with a local model. Package names vary by repository. Check ffmpeg -encoders for libx264. From the project root run

```sh
python3.13 -m venv .env13
.env13/bin/pip install -r requirements.txt
HF_HUB_DISABLE_XET=1 .env13/bin/python -c 'from faster_whisper import WhisperModel; WhisperModel("base.en",device="cpu",compute_type="int8")'
ollama list
sh fixtures.sh
rippflow test --project rippflow.yaml --timeout-seconds 120 --json
```

The one-time model download requires network access. Runtime loads cached weights only. Select rules if Ollama is unavailable. See [settings](CONFIGURATION.md), [design](ARCHITECTURE.md), [policy](EDITORIAL_POLICY.md), [verification](TESTING.md) and [roadmap](ROADMAP.md).

## Review editorial cuts

Open http://127.0.0.1:8765/#cuts for the suggested cut list. The timestamp button plays the original. Preview join skips the proposed interval using the context setting. Browser seeking is approximate. Approve only joins you want. The approved timeline uses actual decisions, while the profile estimate includes pending proposals. The editorial estimate assumes you accept the remaining editorial cuts alone.

## Render approved edits

1. Open http://127.0.0.1:8765/#privacy and preview each proposal. Orange rectangles indicate the timed mask areas on the original proxy. Check the entire transition when a window moves. A full-screen mask hides the whole picture.
2. Approve the CUT, TRIM and positioned BLUR proposals you want. Reject or leave the others pending. You can shorten a proposed interval. Text-only review findings need a source-bound mask before they can render.
3. Click **Render approved edits** and confirm the listed sources and times. The server immediately starts the separate approved-video-blur Rippflow workflow. The selection includes approved masks outside the current filter. Unapproved warnings and unrelated edits are excluded. The review controls lock during rendering.
4. The page shows status and the local output directory. Inspect each s1-edited.mkv (cuts) or s1-blurred.mkv (blur only) or corresponding source copy under runs/<project>/output/renders/<job>/. Verify masks throughout their full intervals before sharing. Pending or rejected masks remain visible. Every audio track follows cuts and can still carry private speech. Nothing is published.

Each confirmed batch gets a new directory. A failed or interrupted job can leave partial files. Use only a completed Rippflow report and verified.json. Review the launcher and FFmpeg logs in that directory, resolve the issue and confirm a new batch. Do not restart editorial processing during a render.

### Correcting unlocated privacy flags

For an existing review, use runs/PROJECT_ID/regions.local.json for unlocated flags. Set revision to the exact decisions.json revision. Map proposal IDs under regions to objects containing boxes. Each box is [startMs, endMs, x, y, width, height] on the original recording. Use even pixel coordinates and dimensions of at least 16 pixels. Check the lead-in, scrolling, tab changes and the end of an exposure. A confirmed false positive can instead be rejected in the dashboard. Run the export command above again. A new review revision requires rechecking these regions.

### YouTube chapters

Run ./process-video as usual. On automatic MP4 export the Rippflow verification
handler creates a matching .chapters.txt file for each eligible video in
~/Videos/Rippflow/Edited. Review the titles and paste the lines into the
YouTube Studio description. Nothing is uploaded. The earlier publishing/chapters.md
is a raw review draft and does not reflect cuts.

The visual scan records large scene changes, including possible OBS transitions.
English Studio tutorial cues in handlers/chapters.py supply fixed titles.
Other visual breaks get generic scene labels. Close changes are grouped and
cut ranges are removed before rounding to whole seconds. A small overlay change
may go undetected. Older reviews without sceneStarts only use narration cues.
No file is emitted without three valid chapters from 00:00 with at least
10 seconds each. Review-only runs do not export chapters.

### YouTube title and description

Automatic exports also write .title.txt and .description.txt alongside the
matching MP4. Review and paste each into its YouTube Studio field. The description
includes the edited chapters when available. Very long lists are thinned at
whole chapter boundaries to leave room for the description. The separate
.chapters.txt retains every marker. Short clips still get both drafts.

The verification handler selects trusted English copy from handlers/youtube.py
using Studio topic cues in retained speech. It never quotes OCR or transcripts.
Unrecognized topics get a generic Studio draft, so review before publishing.
The publishing Markdown inside the run directory is preliminary review material.
Existing exports and drafts are preserved with a numbered suffix on repeat runs.

### Suggested YouTube thumbnail

Automatic MP4 verification also renders a matching .thumbnail.jpg in Edited.
Review and select it manually in YouTube Studio. The local SVG template uses
eight fixed topic treatments selected by the suggested title. No screen pixels,
transcript text, filenames or OCR appear in the graphic. Unrecognized topics
use the Studio overview. Edit handlers/thumbnail.svg for layout and
handlers/thumbnail.py for topic rules. No external service or upload is used.

Install ImageMagick 7 with RSVG support (check magick -list format), Montserrat
and DejaVu Sans. If rendering fails the export reports a skipped thumbnail
and keeps the verified MP4 and other drafts.

### Automatic privacy tracking

Use the usual manual ./process-video command. A new review scans the original
source, even when the previous review used private corrections. No agent or
manual region file is needed for localized OCR matches. Re-exporting an old
review alone reuses its old detections.

The visual handler checks small grayscale frames about every 450 ms. Abrupt
layout changes trigger extra high-resolution OCR with a 1.5 second cooldown.
A change in a corner can also signal an OBS overlay transition. Nearby named
chapters snap to these transitions before final timestamp formatting.

For each localized match the handler compares that rectangle with nearby
frames at about 100 ms intervals in both directions. It adds timing margins,
merges overlapping spans for the same box and removes fully contained duplicates.
Each new position needs its own detection. Coordinates stay on the original
timeline, before cuts. See output/analysis/visual-analysis.json for sceneStarts,
changeSamples and tracked boxes, and output/renders/<job>/verified.json for
the masks actually used. Weak OCR resembling shell redirection to Markdown
followed by a heredoc is a review note. Other email matches keep priority P0.

Sampling and text recognition can miss brief, tiny, scrolling or unrecognized
data. Check before public release. The automatic workflow never grants approval.

### Top-center desktop notifications

Start ./process-video normally. The visual handler samples the upper screen
every 450 ms for centered cards with contrasting edges, a flat background
and two text bands. It records only bounds and timing. It does not need OCR
to read the message. Matching before/after patches allow a clean earlier frame
to cover the card. Otherwise the export blurs just the detected region.
Up to eight reference patches are used per render. Additional cards use blur.
Other privacy masks are applied after restoration, before cuts. As with other
privacy findings, reject a false positive in review and regenerate the export.
A fresh analysis is needed to detect notices on old recordings.

Very short alerts, edge or corner layouts, persistent cards over one minute,
low contrast and stacked banners may be missed. Matching endpoints cannot
guarantee the hidden content stayed still. Check the edited copy before release.
