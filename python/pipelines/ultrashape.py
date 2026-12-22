"""UltraShape 1.0 (infinith/UltraShape, a fine-tune of Hunyuan3D 2.1 under Tencent's Hunyuan 3D 2.1
Community License): a coarse mesh and the picture it came from in, a refined mesh out.

Follows UltraShape's `scripts/infer_dit_refine.py`, with the picture's own transparency in place of
`rembg`, the image encoder built from its pinned config (its weights are in the checkpoint) and the
checkpoint read as weights only.  The mesh it writes has no texture: a texture step follows it.
"""

import json
import os

from . import common
from .shape_volume import is_flat

MEASURE = "triangles"

ULTRASHAPE = ("infinith/UltraShape", "5aeb21a7185d39f042d02b2695802f125a6f5159")
CHECKPOINT = "ultrashape_v1.pt"
DINOV2 = ("facebook/dinov2-large", "47b73eefe95e8d44ec3623f8890bd894b6ea2d6c")
CONFIG = "configs/infer_dit_refine.yaml"
# Points read from the coarse mesh's surface, on its sharp edges and evenly (upstream's script).
SHARP_POINTS = 204800
UNIFORM_POINTS = 204800
# How far the coarse mesh fills the unit cube before it is read (upstream's `--scale`).
MESH_SCALE = 0.99
# Voxel tokens the refiner places detail on (`--num_latents`: upstream's 32768 needs more than
# 13 GiB, 16384 peaks at 9.8 GiB).
DEFAULT_LATENTS = 16384
# The marching-cubes grid the refined surface is read from (upstream's `--octree_res`).
DEFAULT_RESOLUTION = 1024
# Query points decoded at once (upstream's `--chunk_size`, and its advice for little memory).
CHUNK_SIZE = 8000
LOW_VRAM_CHUNK_SIZE = 2048

_paths = {}


def prepare(request):
    weights = common.snapshot(*ULTRASHAPE, allow_patterns=[CHECKPOINT], needs=[CHECKPOINT])
    dinov2 = common.snapshot(*DINOV2, allow_patterns=["config.json"], needs=["config.json"])
    _paths["checkpoint"] = os.path.join(weights, CHECKPOINT)
    _paths["dinov2"] = os.path.join(dinov2, "config.json")
    common.offline()


def load(source, low_vram):
    """UltraShape's pipeline as its inference script builds it, on the GPU or offloading to the CPU."""
    import torch
    from omegaconf import OmegaConf
    from ultrashape.pipelines import UltraShapePipeline
    from ultrashape.utils.misc import instantiate_from_config

    config = OmegaConf.load(os.path.join(source, CONFIG))
    params = config.model.params
    # A plain container: transformers serialises the encoder's config, which OmegaConf's lists are not.
    conditioner_config = OmegaConf.to_container(params.conditioner_config, resolve=True)
    with open(_paths["dinov2"], encoding="utf-8") as file:
        # Built from its config: `from_pretrained` would fetch weights the checkpoint replaces.
        conditioner_config["params"]["main_image_encoder"]["kwargs"]["config"] = json.load(file)
    vae = instantiate_from_config(params.vae_config)
    dit = instantiate_from_config(params.dit_cfg)
    conditioner = instantiate_from_config(conditioner_config)
    weights = torch.load(_paths["checkpoint"], map_location="cpu", weights_only=True)
    vae.load_state_dict(weights["vae"], strict=True)
    dit.load_state_dict(weights["dit"], strict=True)
    conditioner.load_state_dict(weights["conditioner"], strict=True)
    del weights
    for part in (vae, dit, conditioner):
        part.eval()
    vae.enable_flashvdm_decoder()
    pipeline = UltraShapePipeline(
        vae=vae,
        model=dit,
        scheduler=instantiate_from_config(params.scheduler_cfg),
        conditioner=conditioner,
        image_processor=instantiate_from_config(params.image_processor_cfg),
        # The pipeline moves its parts here as it is built: with little memory they wait on the CPU.
        device="cpu" if low_vram else "cuda",
    )
    if low_vram:
        pipeline.enable_model_cpu_offload()
        # Offloading leaves `device` on the CPU, and the pipeline makes its tensors there; the hooks
        # bring each part to the GPU as it runs, so that is where its tensors belong.
        pipeline.device = torch.device("cuda")
    return pipeline, int(params.vae_config.params.voxel_query_res)


def refuse_a_sheet(path):
    """A picture read as a card makes a shape with no inside, in which the refiner finds no
    surface: say so before any weight is loaded."""
    bounds = common.load_mesh(path).bounds
    if is_flat((bounds[1] - bounds[0]).tolist()):
        raise common.BadInput(
            "the picture was read as a flat card, which has no shape to refine: "
            "use a picture of one object on a plain background, or switch refine off"
        )


def run(request, stage):
    source = common.source(request, "UltraShape")
    refuse_a_sheet(request["mesh"])
    import numpy
    import torch
    from ultrashape.surface_loaders import SharpEdgeSurfaceLoader
    from ultrashape.utils import voxelize_from_point

    low_vram = bool(request["lowVram"])
    stage("load")
    pipeline, voxel_resolution = load(source, low_vram)

    stage("preprocess")
    seed = int(request["seed"])
    numpy.random.seed(seed % 2**32)
    torch.manual_seed(seed)
    picture = common.load_cutout(request["image"])
    loader = SharpEdgeSurfaceLoader(num_sharp_points=SHARP_POINTS, num_uniform_points=UNIFORM_POINTS)
    # By its path: the loader merges the vertices its sharp-edge sampling needs shared.
    surface = loader(request["mesh"], normalize_scale=MESH_SCALE).to("cuda", dtype=torch.float16)
    latents = int(request.get("latents") or DEFAULT_LATENTS)
    _, voxels = voxelize_from_point(surface[:, :, :3], latents, resolution=voxel_resolution)
    del surface

    stage("generate")
    with torch.autocast(device_type="cuda", dtype=torch.bfloat16):
        meshes, _ = pipeline(
            image=picture,
            voxel_cond=voxels,
            generator=torch.Generator("cuda").manual_seed(seed),
            box_v=1.0,
            mc_level=0.0,
            octree_resolution=int(request.get("resolution") or DEFAULT_RESOLUTION),
            num_inference_steps=int(request["steps"]),
            guidance_scale=float(request["guidance"]),
            num_chunks=LOW_VRAM_CHUNK_SIZE if low_vram else CHUNK_SIZE,
            enable_pbar=False,
        )
    refined = meshes[0]
    torch.cuda.empty_cache()

    stage("export")
    refined.export(request["output"])
    return len(refined.faces)
