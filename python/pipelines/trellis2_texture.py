"""TRELLIS.2's texturing (microsoft/TRELLIS.2-4B, MIT): a mesh and a picture in, the mesh with
PBR textures out.

Follows TRELLIS.2's `example_texturing.py`, with the stand-ins the `trellis2` pipeline uses, and
exported as that pipeline exports: decimated, unwrapped and baked from the voxel volume, so the
mesh keeps the shape it was given.
"""

import os

from . import common, trellis2

MEASURE = "triangles"

CONFIG_FILE = "texturing_pipeline.json"
# The grid the texture is sampled on: TRELLIS.2 has a texture model for each.
RESOLUTIONS = (512, 1024)

_paths = {}


def prepare(request):
    trellis, birefnet, dinov3 = trellis2.snapshots(CONFIG_FILE)

    def edit(config):
        args = config["args"]
        args["rembg_model"]["args"]["model_name"] = birefnet
        args["image_cond_model"]["args"]["model_name"] = dinov3

    _paths["folder"] = common.model_folder(request, "trellis2_texture", trellis, edit, CONFIG_FILE)
    common.offline()


def run(request, stage):
    # TRELLIS.2's sparse attention runs on flash-attn (it has no SDPA backend); set before import.
    os.environ["ATTN_BACKEND"] = "flash_attn"
    common.source(request, "TRELLIS.2")
    import o_voxel
    import torch
    from trellis2.pipelines import Trellis2TexturingPipeline

    stage("load")
    pipeline = Trellis2TexturingPipeline.from_pretrained(_paths["folder"])
    pipeline.low_vram = bool(request["lowVram"])
    pipeline.cuda()

    stage("preprocess")
    picture = pipeline.preprocess_image(common.load_cutout(request["image"]))
    mesh = pipeline.preprocess_mesh(common.load_mesh(request["mesh"]))

    stage("generate")
    resolution = int(request.get("resolution") or RESOLUTIONS[0])
    if resolution not in RESOLUTIONS:
        raise common.BadInput(f"a texture is sampled at 512 or 1024, not {resolution}")
    # Without gradients, as TRELLIS.2's own `run` samples: the volume leaves as numpy.
    with torch.no_grad():
        torch.manual_seed(int(request["seed"]))
        condition = pipeline.get_cond([picture], resolution)
        shape = pipeline.encode_shape_slat(mesh, resolution)
        texture = pipeline.sample_tex_slat(
            condition,
            pipeline.models[f"tex_slat_flow_model_{resolution}"],
            shape,
            common.sampler(request),
        )
        del shape
        torch.cuda.empty_cache()
        volume = pipeline.decode_tex_slat(texture)
        torch.cuda.empty_cache()

    stage("export")
    glb = o_voxel.postprocess.to_glb(
        vertices=torch.from_numpy(mesh.vertices).float(),
        faces=torch.from_numpy(mesh.faces).int(),
        attr_volume=volume.feats,
        coords=volume.coords[:, 1:],
        attr_layout=pipeline.pbr_attr_layout,
        grid_size=resolution,
        aabb=[[-0.5, -0.5, -0.5], [0.5, 0.5, 0.5]],
        decimation_target=int(request["decimationTarget"]),
        texture_size=int(request["textureSize"]),
        remesh=False,
    )
    glb.export(request["output"], extension_webp=True)
    return len(glb.faces)
