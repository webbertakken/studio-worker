"""TRELLIS.2 (microsoft/TRELLIS.2-4B, MIT).

Follows TRELLIS.2's `example.py` (low-VRAM, 1024 cascade), with BiRefNet in place of the gated
RMBG-2.0, the ungated DINOv3 mirror in place of `facebook/dinov3-vitl16-pretrain-lvd1689m`, and
every weight at a pinned revision.

As the first step of a chain (`shapeOnly`) it stops at the shape: the untextured mesh is the
output, and the picture with its background removed is kept at `cutout` for the steps after it.
"""

import os

from . import common

MEASURE = "triangles"

TRELLIS2 = ("microsoft/TRELLIS.2-4B", "af44b45f2e35a493886929c6d786e563ec68364d")
TRELLIS_IMAGE_LARGE = ("microsoft/TRELLIS-image-large", "25e0d31ffbebe4b5a97464dd851910efc3002d96")
SS_DECODER = "ckpts/ss_dec_conv3d_16l8_fp16"
BIREFNET = ("ZhengPeng7/BiRefNet", "e2bf8e4460fc8fa32bba5ea4d94b3233d367b0e4")
DINOV3 = ("camenduru/dinov3-vitl16-pretrain-lvd1689m", "3c276edd87d6f6e569ff0c4400e086807d0f3881")
DEFAULT_RESOLUTION = 1024
MAX_NUM_TOKENS = 49152
# nvdiffrast's limit on a mesh before export (TRELLIS.2's example.py).
MAX_FACES_BEFORE_EXPORT = 16777216
# Triangles of the shape a chain hands on: a refiner reads its surface as points on a 128 grid,
# which 500 000 triangles describe many times over.  Safe range 100 000..=2 000 000.
SHAPE_FACES = 500000
# The longest side of a picture before its background is removed (TRELLIS.2's preprocess_image).
CUTOUT_MAX_PX = 1024

_paths = {}


def pipeline_type(resolution):
    """TRELLIS.2's pipeline for a resolution: 512 samples once; 1024 and 1536 cascade from 512."""
    return "512" if resolution <= 512 else f"{resolution}_cascade"


def snapshots(config_file):
    """TRELLIS.2's snapshot with `config_file`, and the ungated stand-ins it is pointed at."""
    trellis = common.snapshot(
        *TRELLIS2, allow_patterns=[config_file, "ckpts/*"], needs=[config_file]
    )
    birefnet = common.snapshot(*BIREFNET)
    dinov3 = common.snapshot(*DINOV3)
    return trellis, birefnet, dinov3


def prepare(request):
    trellis, birefnet, dinov3 = snapshots("pipeline.json")
    large = common.snapshot(
        *TRELLIS_IMAGE_LARGE, allow_patterns=[f"{SS_DECODER}.json", f"{SS_DECODER}.safetensors"]
    )

    def edit(config):
        args = config["args"]
        # The sparse-structure decoder lives in TRELLIS-image-large: named by its local path.
        args["models"]["sparse_structure_decoder"] = f"{large}/{SS_DECODER}"
        args["rembg_model"]["args"]["model_name"] = birefnet
        args["image_cond_model"]["args"]["model_name"] = dinov3

    _paths["folder"] = common.model_folder(request, "trellis2", trellis, edit)
    common.offline()


def cut_out(pipeline, picture):
    """The picture with a transparent background: its own transparency when it has any, else what
    the pipeline's model removes, at the size TRELLIS.2's `preprocess_image` removes it."""
    if picture.mode == "RGBA" and picture.getextrema()[3][0] < 255:
        return picture
    from PIL import Image

    scale = min(1, CUTOUT_MAX_PX / max(picture.size))
    if scale < 1:
        size = (int(picture.width * scale), int(picture.height * scale))
        picture = picture.resize(size, Image.Resampling.LANCZOS)
    if pipeline.low_vram:
        pipeline.rembg_model.to(pipeline.device)
    cutout = pipeline.rembg_model(picture.convert("RGB"))
    if pipeline.low_vram:
        pipeline.rembg_model.cpu()
    return cutout


def shape(pipeline, picture, seed, sparse_structure, shape_slat, kind):
    """The shape alone, as TRELLIS.2's `run` makes it before it samples the texture."""
    import torch

    torch.manual_seed(seed)
    cond_512 = pipeline.get_cond([picture], 512)
    coords = pipeline.sample_sparse_structure(cond_512, 32, 1, sparse_structure)
    models = pipeline.models
    if kind == "512":
        slat = pipeline.sample_shape_slat(cond_512, models["shape_slat_flow_model_512"], coords, shape_slat)
        resolution = 512
    else:
        slat, resolution = pipeline.sample_shape_slat_cascade(
            cond_512,
            pipeline.get_cond([picture], 1024),
            models["shape_slat_flow_model_512"],
            models["shape_slat_flow_model_1024"],
            512,
            int(kind.split("_")[0]),
            coords,
            shape_slat,
            MAX_NUM_TOKENS,
        )
    torch.cuda.empty_cache()
    mesh = pipeline.decode_shape_slat(slat, resolution)[0][0]
    mesh.fill_holes()
    return mesh


def export_shape(request, mesh):
    """The shape as an untextured GLB facing +Z, at the request's output.  Returns its triangles."""
    import trimesh

    mesh.simplify(SHAPE_FACES)
    vertices = common.gltf_frame(mesh.vertices.cpu().numpy())
    faces = mesh.faces.cpu().numpy()
    trimesh.Trimesh(vertices=vertices, faces=faces, process=False).export(request["output"])
    return len(faces)


def run(request, stage):
    # TRELLIS.2's sparse attention runs on flash-attn (it has no SDPA backend); set before import.
    os.environ["ATTN_BACKEND"] = "flash_attn"
    common.source(request, "TRELLIS.2")
    import torch
    from trellis2.pipelines import Trellis2ImageTo3DPipeline

    stage("load")
    pipeline = Trellis2ImageTo3DPipeline.from_pretrained(_paths["folder"])
    pipeline.low_vram = bool(request["lowVram"])
    pipeline.cuda()

    stage("preprocess")
    cutout = cut_out(pipeline, common.load_picture(request["image"]))
    if request.get("cutout"):
        cutout.save(request["cutout"])
    picture = pipeline.preprocess_image(cutout)

    stage("generate")
    seed = int(request["seed"])
    steps = int(request["steps"])
    guided = common.sampler(request, guidance=request["guidance"])
    kind = pipeline_type(int(request.get("resolution") or DEFAULT_RESOLUTION))
    if request.get("shapeOnly"):
        # Without gradients, as TRELLIS.2's own `run` samples.
        with torch.no_grad():
            mesh = shape(pipeline, picture, seed, guided, guided, kind)
        torch.cuda.empty_cache()
        stage("export")
        return export_shape(request, mesh)
    meshes = pipeline.run(
        picture,
        seed=seed,
        sparse_structure_sampler_params=guided,
        shape_slat_sampler_params=guided,
        tex_slat_sampler_params={"steps": steps},
        preprocess_image=False,
        pipeline_type=kind,
        max_num_tokens=MAX_NUM_TOKENS,
    )
    mesh = meshes[0]
    mesh.simplify(MAX_FACES_BEFORE_EXPORT)
    torch.cuda.empty_cache()

    stage("export")
    return common.export_voxel_mesh(request, mesh, mesh.layout, voxel_size=mesh.voxel_size)
