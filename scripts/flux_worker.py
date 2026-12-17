#!/usr/bin/env python3
"""100% offline local FLUX.1-dev Q5_K_S Img2Img worker for fuwMediaReproducer."""

import json
import os
import sys

# Redirect Python/PyTorch/CUDA stdout away from the JSON-lines protocol pipe BEFORE importing heavy libraries.
_PROTO_FD = os.dup(1)
os.dup2(2, 1)
_PROTO_OUT = os.fdopen(_PROTO_FD, "w", encoding="utf-8", buffering=1)

# Guarantee zero network access during runtime inference.
os.environ["HF_HUB_OFFLINE"] = "1"
os.environ["TRANSFORMERS_OFFLINE"] = "1"
os.environ["HF_HUB_DISABLE_TELEMETRY"] = "1"
os.environ.setdefault("TOKENIZERS_PARALLELISM", "false")

import gc
import time
import numpy as np
import torch
from PIL import Image
from diffusers import (
    FluxImg2ImgPipeline,
    FluxTransformer2DModel,
    GGUFQuantizationConfig,
)

GENERIC_PROMPT = (
    "high-resolution 4k professional DSLR photograph, sharp focus, "
    "realistic natural details, crisp fine textures, natural lighting, "
    "no blur, no compression artifacts"
)
PASS1_STEPS = 24
PASS2_STEPS = 20
PASS2_STRENGTH = 0.35
MIN_OVERLAP = 192


def emit(obj: dict) -> None:
    _PROTO_OUT.write(json.dumps(obj, ensure_ascii=True) + "\n")
    _PROTO_OUT.flush()


def round_mult16(val: float, minimum: int = 512) -> int:
    return max(minimum, int(round(val / 16.0)) * 16)


def plan_pass1_dims(src_w: int, src_h: int) -> tuple[int, int]:
    sw = max(src_w, 2)
    sh = max(src_h, 2)
    scale = min(1536.0 / max(sw, sh), ((1536.0 * 1024.0) / float(sw * sh)) ** 0.5)
    w1 = round_mult16(sw * scale, 512)
    h1 = round_mult16(sh * scale, 512)
    while w1 * h1 > 1536 * 1024 + 16 * 1536 and max(w1, h1) > 512:
        if w1 >= h1:
            w1 -= 16
        else:
            h1 -= 16
    return w1, h1


def plan_pass2_dims(w1: int, h1: int) -> tuple[int, int]:
    s = min(2.0, 3840.0 / float(max(w1, h1)))
    w2 = max(w1, min(3840, round_mult16(w1 * s, 512)))
    h2 = max(h1, min(3840, round_mult16(h1 * s, 512)))
    return w2, h2


def plan_axis_coords(length: int, tile_size: int, min_overlap: int = MIN_OVERLAP) -> list[int]:
    if length <= tile_size:
        return [0]
    step = max(64, tile_size - min_overlap)
    coords = []
    pos = 0
    while pos + tile_size < length:
        coords.append(pos)
        pos += step
    coords.append(length - tile_size)
    return coords


def make_1d_weights(coords: list[int], tile_size: int) -> list[np.ndarray]:
    weights = []
    for i, c in enumerate(coords):
        w = np.ones(tile_size, dtype=np.float32)
        if i > 0:
            ov = (coords[i - 1] + tile_size) - c
            if ov > 0:
                t = (np.arange(ov, dtype=np.float32) + 0.5) / float(ov)
                w[:ov] = 0.5 * (1.0 - np.cos(np.pi * t))
        if i < len(coords) - 1:
            ov = (c + tile_size) - coords[i + 1]
            if ov > 0:
                t = (np.arange(ov, dtype=np.float32) + 0.5) / float(ov)
                w[-ov:] = 0.5 * (1.0 + np.cos(np.pi * t))
        weights.append(w)
    return weights


def load_pipeline(engine_dir: str) -> tuple[FluxImg2ImgPipeline, bool]:
    models_dir = os.path.join(engine_dir, "models")
    flux_base = os.path.join(models_dir, "flux_base")
    flux_gguf = os.path.join(models_dir, "flux_gguf", "flux1-dev-Q5_K_S.gguf")
    if not os.path.isdir(flux_base) or not os.path.isfile(flux_gguf):
        raise FileNotFoundError(
            f"Missing FLUX local weights under {models_dir}"
        )

    transformer = FluxTransformer2DModel.from_single_file(
        flux_gguf,
        quantization_config=GGUFQuantizationConfig(compute_dtype=torch.bfloat16),
        config=flux_base,
        subfolder="transformer",
        torch_dtype=torch.bfloat16,
        local_files_only=True,
    )
    pipe = FluxImg2ImgPipeline.from_pretrained(
        flux_base,
        transformer=transformer,
        torch_dtype=torch.bfloat16,
        local_files_only=True,
    )
    use_sequential = False
    free_gib = 0.0
    total_gib = 0.0
    if torch.cuda.is_available():
        free_b, total_b = torch.cuda.mem_get_info()
        free_gib = free_b / (1024 ** 3)
        total_gib = total_b / (1024 ** 3)
        if free_gib < 1.5:
            raise RuntimeError(
                f"Insufficient free GPU VRAM ({free_gib:.1f} GiB free of {total_gib:.1f} GiB). "
                "Close other GPU-heavy apps and try again."
            )
        if free_gib < 10.0:
            print(
                f"[FLUX] Low free VRAM ({free_gib:.1f}/{total_gib:.1f} GiB); enabling sequential CPU offload.",
                file=sys.stderr,
                flush=True,
            )
            use_sequential = True

    pipe.vae.enable_tiling()
    pipe.vae.enable_slicing()
    if use_sequential:
        try:
            pipe.enable_sequential_cpu_offload()
        except Exception as exc:
            raise RuntimeError(
                f"Low free VRAM ({free_gib:.1f}/{total_gib:.1f} GiB) and sequential offload failed ({exc}). "
                "Free at least 10 GiB VRAM and retry."
            ) from exc
        return pipe, True
    pipe.enable_model_cpu_offload()
    return pipe, False


def switch_sequential_offload(pipe: FluxImg2ImgPipeline) -> None:
    from accelerate.hooks import remove_hook_from_module

    for comp_name in ("vae", "text_encoder", "text_encoder_2", "transformer"):
        comp = getattr(pipe, comp_name, None)
        if comp is not None:
            remove_hook_from_module(comp, recurse=True)
            comp.to("cpu")
    gc.collect()
    torch.cuda.empty_cache()
    pipe.vae.enable_tiling()
    pipe.vae.enable_slicing()
    pipe.enable_sequential_cpu_offload()


def run_request(
    pipe_state: dict,
    engine_dir: str,
    req: dict,
) -> dict:
    req_id = req["id"]
    src_path = req["input"]
    out_path = req["output"]
    partial_dir = req.get("partial_dir") or os.path.dirname(out_path)
    strength = max(0.30, min(0.75, float(req.get("strength", 0.58))))
    target_4k = bool(req.get("target_4k", True))
    seed = int(req.get("seed", 42))

    if pipe_state["pipe"] is None:
        emit({"event": "progress", "id": req_id, "done": 0, "total": 1, "stage": "FLUX Load", "partial": None})
        pipe_state["pipe"], pipe_state["sequential"] = load_pipeline(engine_dir)

    pipe: FluxImg2ImgPipeline = pipe_state["pipe"]
    src = Image.open(src_path).convert("RGB")
    w1, h1 = plan_pass1_dims(src.width, src.height)
    w2, h2 = plan_pass2_dims(w1, h1) if target_4k else (w1, h1)

    p1_est_steps = max(1, int(PASS1_STEPS * strength))
    tile_size = max(512, (min(1152, w2, h2) // 16) * 16)
    x_coords = plan_axis_coords(w2, tile_size, MIN_OVERLAP) if target_4k else [0]
    y_coords = plan_axis_coords(h2, tile_size, MIN_OVERLAP) if target_4k else [0]
    tile_total = len(x_coords) * len(y_coords) if target_4k else 0
    total_units = p1_est_steps + tile_total

    def execute_pass():
        t0 = time.time()
        init1 = src.resize((w1, h1), Image.Resampling.BICUBIC)

        def on_step(_pipe, step_idx, _timestep, cb_kwargs):
            done = min(step_idx + 1, p1_est_steps)
            emit(
                {
                    "event": "progress",
                    "id": req_id,
                    "done": done,
                    "total": total_units,
                    "stage": "FLUX Pass 1",
                    "partial": None,
                }
            )
            return cb_kwargs

        out_p1 = pipe(
            prompt=GENERIC_PROMPT,
            image=init1,
            width=w1,
            height=h1,
            strength=strength,
            num_inference_steps=PASS1_STEPS,
            guidance_scale=3.5,
            generator=torch.Generator(device="cuda").manual_seed(seed),
            callback_on_step_end=on_step,
        ).images[0]

        if not target_4k:
            os.makedirs(os.path.dirname(out_path), exist_ok=True)
            out_p1.save(out_path)
            return w1, h1, time.time() - t0

        os.makedirs(partial_dir, exist_ok=True)
        pass1_partial = os.path.join(partial_dir, f"pass1_{req_id}.png")
        out_p1.save(pass1_partial)
        emit(
            {
                "event": "progress",
                "id": req_id,
                "done": p1_est_steps,
                "total": total_units,
                "stage": "FLUX 4K",
                "partial": pass1_partial,
            }
        )

        upscaled = out_p1.resize((w2, h2), Image.Resampling.BICUBIC)
        wx_list = make_1d_weights(x_coords, tile_size)
        wy_list = make_1d_weights(y_coords, tile_size)

        accum = np.zeros((h2, w2, 3), dtype=np.float32)
        wsum = np.zeros((h2, w2, 1), dtype=np.float32)

        tile_done = 0
        for yi, y0 in enumerate(y_coords):
            for xi, x0 in enumerate(x_coords):
                crop = upscaled.crop((x0, y0, x0 + tile_size, y0 + tile_size))
                out_tile = pipe(
                    prompt=GENERIC_PROMPT,
                    image=crop,
                    width=tile_size,
                    height=tile_size,
                    strength=PASS2_STRENGTH,
                    num_inference_steps=PASS2_STEPS,
                    guidance_scale=3.5,
                    generator=torch.Generator(device="cuda").manual_seed(seed),
                ).images[0]
                tile_arr = np.asarray(out_tile, dtype=np.float32)
                w2d = np.outer(wy_list[yi], wx_list[xi])[:, :, None]
                accum[y0 : y0 + tile_size, x0 : x0 + tile_size] += tile_arr * w2d
                wsum[y0 : y0 + tile_size, x0 : x0 + tile_size] += w2d

                tile_done += 1
                emit(
                    {
                        "event": "progress",
                        "id": req_id,
                        "done": p1_est_steps + tile_done,
                        "total": total_units,
                        "stage": f"FLUX 4K ({tile_done}/{tile_total})",
                        "partial": None,
                    }
                )

        merged = np.clip(accum / np.maximum(wsum, 1e-6), 0.0, 255.0).astype(np.uint8)
        os.makedirs(os.path.dirname(out_path), exist_ok=True)
        Image.fromarray(merged, mode="RGB").save(out_path)
        return w2, h2, time.time() - t0

    try:
        out_w, out_h, elapsed = execute_pass()
    except torch.cuda.OutOfMemoryError:
        if pipe_state["sequential"]:
            raise
        switch_sequential_offload(pipe)
        pipe_state["sequential"] = True
        out_w, out_h, elapsed = execute_pass()

    gc.collect()
    if torch.cuda.is_available():
        torch.cuda.empty_cache()

    return {
        "event": "done",
        "id": req_id,
        "output": out_path,
        "width": out_w,
        "height": out_h,
        "elapsed_secs": round(elapsed, 3),
        "backend": "CUDA FLUX.1-dev",
    }


def main() -> None:
    if len(sys.argv) >= 2:
        engine_dir = sys.argv[1]
    else:
        local = os.environ.get("LOCALAPPDATA") or os.path.expanduser("~")
        engine_dir = os.path.join(local, "fuwMediaReproducer", "flux_engine")

    pipe_state = {"pipe": None, "sequential": False}
    emit({"event": "ready", "engine_dir": engine_dir, "pid": os.getpid()})

    while True:
        line = sys.stdin.readline()
        if not line:
            break
        line = line.strip()
        if not line:
            continue
        try:
            msg = json.loads(line)
        except Exception as exc:
            emit({"event": "error", "id": 0, "message": f"Invalid JSON: {exc}"})
            continue

        cmd = msg.get("cmd")
        if cmd == "shutdown":
            break
        if cmd == "release":
            if pipe_state["pipe"] is not None:
                pipe_state["pipe"] = None
                gc.collect()
                if torch.cuda.is_available():
                    torch.cuda.empty_cache()
            emit({"event": "released"})
            continue
        if cmd == "run":
            req_id = msg.get("id", 0)
            try:
                res = run_request(pipe_state, engine_dir, msg)
                emit(res)
            except Exception as exc:
                emit({"event": "error", "id": req_id, "message": str(exc)})
            continue

        emit({"event": "error", "id": msg.get("id", 0), "message": f"Unknown command: {cmd}"})


if __name__ == "__main__":
    main()
