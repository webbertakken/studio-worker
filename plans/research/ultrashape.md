# UltraShape 1.0: research for a TRELLIS.2 + UltraShape workflow

Researched on 2026-12-21, against the primary sources linked below.
Each claim says how it is known: verified (source read), inferred, or assumed.

## What it is

- UltraShape 1.0 refines a coarse mesh into a detailed, watertight one, guided by the picture the mesh came from.
- Paper: [arXiv 2512.21185](https://arxiv.org/abs/2512.21185), v2 of 2025-12-25, PKU-YuanGroup and others (verified).
- Method: voxel queries taken from the coarse geometry (128 per side) anchor a diffusion transformer through RoPE,
  so the model only synthesises local detail; a shape VAE decodes the result and marching cubes extracts it (verified).
- It makes geometry only: the output GLB has no texture and no UV (verified: `scripts/infer_dit_refine.py`).
- The coarse mesh may come from any model; upstream names Hunyuan3D 2.1, the community pairs it with TRELLIS.2
  (verified: README; inferred for TRELLIS.2 from community write-ups, not yet run here).

## Versions

| Part | Latest | Checked |
| --- | --- | --- |
| Code | [PKU-YuanGroup/UltraShape-1.0](https://github.com/PKU-YuanGroup/UltraShape-1.0) `main` at `5e8dcef` (2026-01-06); no tags, no releases | GitHub API |
| Weights | [infinith/UltraShape](https://huggingface.co/infinith/UltraShape) at `5aeb21a` (2026-01-31), not gated | Hugging Face API |
| Successor | none found: no UltraShape 1.5 or 2.0 on GitHub, Hugging Face or the web | web search |
| TRELLIS.2 | `microsoft/TRELLIS.2` `main` is still `75fbf01`, the revision the `trellis` environment pins | `git ls-remote` |

- Weights: `ultrashape_v1.pt` (7.37 GB: VAE, DiT and conditioner in one file, the only file inference loads;
  verified) and `vae/vae_step=15000.ckpt` (0.66 GB; inferred to serve training only).
- The memory optimisations of the fork `jclarkk/UltraShape-1.0` are merged upstream (pull request 15) (verified).

## Inputs and settings

- Inputs: the picture (RGBA, or its background is removed with `rembg`) and the coarse mesh (`.glb` or `.obj`) (verified).
- `--steps` 50 by default, 12 to go faster; `--num_latents` 32 768 (8 192 for low memory); `--chunk_size` 8 000
  (2 048 for low memory); `--octree_res` 1 024 (marching cubes resolution); `--scale` 0.99; `--seed`;
  `--low_vram` (model CPU offload) (verified: the script's arguments and the README).
- Image encoder: `facebook/dinov2-large` at 1 022 px (Apache 2.0, not gated) (verified: config and model card).

## Memory and time (reported by others, not yet measured here)

- An RTX 4090 with 24 GB ran octree 1 008 in about 40 s with flash-attn, after the merged optimisations
  (issue 4, a user's report).
- Octree 1 024 fits in 16 GB, 1 536 needs an A100 with 40 GB (issue 4, the contributor's report).
- Before those optimisations a 24 GB card ran out of memory at the defaults (issue 4).

## Environment

- Upstream: Python 3.10, torch 2.5.1 (CUDA 12.1), diffusers 0.30.0, transformers 4.37.2, numpy 1.24.4,
  pymeshlab 2022.2.post3, flash-attn 2.8.3, `cubvh` built from source for sparse marching cubes (verified).
- This is Hunyuan3D 2.1's stack: the worker's `hunyuan3d` environment (torch 2.5.1 + cu124, numpy 1.24,
  diffusers 0.30) is the nearest fit (inferred from both requirement lists; not yet built).
- `diso` (CC BY-NC 4.0) is only imported for the `dmc` surface extractor; the default extractor is `cubvh`'s, so
  `diso` need not be installed (verified: `surface_extractors.py`).

## Licences

| Part | Licence | Source |
| --- | --- | --- |
| UltraShape code | Tencent Hunyuan 3D 2.1 Community License Agreement | the repository's `LICENSE` and `Notice.txt` |
| UltraShape weights | the same: a fine-tune of `tencent/Hunyuan3D-2.1`, so a Model Derivative under that agreement | maintainer, issue 11 |
| `cubvh` | MIT | GitHub |
| `rembg` | MIT | GitHub |
| `facebook/dinov2-large` | Apache 2.0 | model card |
| `diso` | CC BY-NC 4.0 (not needed) | PyPI |
| TRELLIS.2 | MIT | GitHub, model card |

- The Hugging Face card of the weights still says `apache-2.0`. A maintainer answered in
  [issue 11](https://github.com/PKU-YuanGroup/UltraShape-1.0/issues/11) (2026-01-05): "Since our model is finetuned
  from Hunyuan 3D 2.1, our LICENSE follows Tencent Hunyuan 3D 2.1 community license agreement. We have removed the
  Apache-2 tag in the README." The card's tag is stale (verified).
- The agreement "does not apply in the European Union, United Kingdom and South Korea" (its header), grants its
  rights "for the Territory only" (section 2), and forbids using, reproducing, modifying, distributing or displaying
  the works, their output or their results outside the Territory (section 5c) (verified: `LICENSE`).
- Section 5b forbids using the works or their output to improve any other AI model (verified).
- Section 4 asks for a separate licence above 1 million monthly active users (verified).
- [Issue 25](https://github.com/PKU-YuanGroup/UltraShape-1.0/issues/25) (2026-10-31) asks whether the pipeline may be
  used in France for game assets; it has no answer from the maintainers (verified).
- This is the licence of Hunyuan3D 2.1, which the worker already holds as the `hunyuan3d` pipeline: Webber decided
  to use that one for personal use only, off every public and commercial path (`DECISIONS.md`, "Image to 3D",
  "Licences").

### What it means here

- For an operator in the European Union the agreement grants nothing: neither running UltraShape nor using a mesh
  it refined is licensed there (verified from the text; not legal advice).
- A mesh refined by UltraShape therefore cannot ship in a published game or product made in the European Union.
- TRELLIS.2 alone (MIT) carries no such limit (verified). Its `Trellis2TexturingPipeline` takes a mesh and a
  picture (verified: `trellis2/pipelines/trellis2_texturing.py`, `example_texturing.py`); not yet run here.
- Whether Webber uses UltraShape as he uses Hunyuan3D 2.1 is his decision; no weights are downloaded and nothing
  runs until he has made it.

## The workflow this points to

1. TRELLIS.2 (`trellis2` pipeline): picture to a coarse textured mesh; this is also the baseline to compare against.
2. UltraShape: the picture and the coarse mesh to a refined, untextured mesh.
3. TRELLIS.2 texturing (`Trellis2TexturingPipeline`): the picture and the refined mesh to a textured GLB with PBR
   maps.
