# Findings: ACE Music V1 Flash, the default model (investigated 2026-12-21)

## 1. The engine's process tree keeps VRAM after a plain SIGTERM

The engine runs as a tree: `python -m acemusic.engine` → LM worker + DiT worker → vLLM
EngineCore. Sending SIGTERM to the tree stops everything **except the vLLM EngineCore**
(a grandchild), which is orphaned and keeps ~4.7 GB of VRAM until SIGKILL. Measured:

| Process | VRAM left after SIGTERM |
|---|---|
| `VLLM::EngineCore` | 4714 MiB |
| `acemusic.backend.pytorch.worker` (DiT + decoder) | 534 MiB |

**Our handling:** the engine runs in its own process group (Windows: its own process group, killed
with `taskkill /T`); unloading sends `shutdown`, then SIGTERM to the group, then SIGKILL, and the
VRAM is checked back at baseline after every test.

## 2. What is on disk

`~/.local/share/acemusic/` (an `acemusic` install: upstream's installer or setup):

```
models/
  lm-int8/   2.5 GB  Qwen3.5-2B fine-tune (int8, compressed-tensors) + "loop" head
  dit/       5.5 GB  Diffusion transformer, bf16, 24 layers (hybrid linear/full attention)
  decoder/   0.7 GB  Latent → 48 kHz stereo audio (1920 samples per latent = 25 latents/s)
runtime/     9.1 GB  uv-managed CPython 3.13 venv: torch 2.14, vLLM 0.34, flashinfer, transformers 5.20
outputs/     generated songs
```

The Hugging Face repo `ACE-Music/ACE-Music-V1-Flash` ships per-variant folders
(`lm-fp8`, `lm-int8`, `lm-int4`, `drafter`, `dit`, `decoder`), so we can
download only what the hardware needs.

**Licenses:** code is Apache-2.0. The **weights** use the *ACE Music v1 Flash
Community License*. Read it before using generated music commercially
(for example in a shipped video game).

## 3. How the model works (from the bundled `acemusic` 0.3.2 package)

A pipeline in four stages:

1. **Plan**: the LM writes YAML (bpm, caption, duration, keyscale, language, time signature).
2. **ABC score**: the LM writes melody and chords in **ABC notation** (symbolic music!).
3. **Music tokens**: the LM writes semantic audio tokens (~33 tok/s on the RTX 3060).
4. **DiT + decoder**: render the tokens to audio, streamed window by window while tokens arrive.

Measured on this machine (RTX 3060 12 GB): a 248 s song took ~190 s, faster than real time.

### Inputs (`options.py`)
- `caption` (required) and `lyrics` (≤ 4096 chars combined; empty means `[Instrumental]`)
- `duration` (up to 10 min), `bpm`, `keyscale`, `timesignature`, `language` (30+ languages)
- `seed`, `sampler`, `steps`, `cfg_scale`, per-stage LM sampling (temperature/top_k/top_p/penalty)
- `score`: give your own ABC score (cover / re-render), with `score_semitones` / `score_octaves` transposition
- `plan_caption`: override the description the model writes
- `concurrency` 1–4 (batch several songs)

### Editing ops (`engine.py`)
- **retake at T seconds**: fork a song at time T with a new seed and regenerate from there
- **fork from an ABC prefix**: edit the score from bar N and regenerate from there
- **cover**: give a reference song's score and re-sing or re-arrange it

### Engine protocol
`python -m acemusic.engine` speaks **JSON Lines v1 over stdio** (ops: `hello`,
`normalize`, `start`, `cancel`, `retake`, `import`, `pcm`, `export`, `profile`, …).
We drive it from our own Rust supervisor without patching it.

### Other backends in the same package
`backend/cpp` (native `acemusic-lm` / `acemusic-audio` programs, also an `audio.cpp`
server adapter), `backend/mlx` (Apple), `backend/step15` (**ACE-Step 1.5**),
`backend/step10`, and `backend/yue2`. The C++ backend is a future path to
running the model without Python.

## 4. Answers to the big questions

| Question | Answer |
|---|---|
| Does Flash write lyrics? | **No.** Lyrics are an input. Empty lyrics mean instrumental. We need a separate lyrics writer (see ROADMAP). |
| Does Flash output multitrack/stems? | **No.** One 48 kHz stereo mix. No stem code in the package. |
| How does Suno do stems, then? | That is a software layer: source separation plus "add layer" generation on top of the mix. |
| Can we still get tracks? | Yes, in three ways: (a) **stem separation** (Demucs / BS-RoFormer) as post-processing; (b) **ABC → MIDI**: Flash's own score gives real melody and chords as notes; (c) **ACE-Step 1.5**, a different open model (supported by the same runtime) with track extraction and "add a layer" generation. |
| Can it be a sequencer? | A **song/section sequencer, yes**: timeline, retake from T, edit the score and re-render, then stems for mixing. A full DAW with per-track generation needs ACE-Step 1.5 or separation. |
| Native Rust inference? | Not now. It would mean porting a hybrid Qwen3.5 (gated delta-net), a DiT and a decoder to candle/burn: months of work. Rust supervises the Python engine instead. The C++ backend is the later route. |
