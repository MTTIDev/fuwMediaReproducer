#!/usr/bin/env python3
"""On-demand local installer for fuwMediaReproducer's FLUX.1-dev Q5_K_S Img2Img engine."""

import argparse
import glob
import os
import subprocess
import sys


def run_step(cmd: list[str], desc: str) -> None:
    print(f"[FLUX-SETUP] {desc}", flush=True)
    proc = subprocess.run(cmd, check=False)
    if proc.returncode != 0:
        raise RuntimeError(f"Step failed ({proc.returncode}): {' '.join(cmd)}")


def default_engine_dir() -> str:
    local = os.environ.get("LOCALAPPDATA")
    if local:
        return os.path.join(local, "fuwMediaReproducer", "flux_engine")
    xdg = os.environ.get("XDG_DATA_HOME") or os.path.join(os.path.expanduser("~"), ".local", "share")
    return os.path.join(xdg, "fuwMediaReproducer", "flux_engine")


def venv_python(venv_dir: str) -> str:
    if os.name == "nt":
        return os.path.join(venv_dir, "Scripts", "python.exe")
    return os.path.join(venv_dir, "bin", "python")


def main() -> int:
    parser = argparse.ArgumentParser(description="Install local FLUX.1-dev GGUF Q5_K_S engine for fuwMediaReproducer.")
    parser.add_argument("--engine-dir", default=default_engine_dir(), help="Target flux_engine directory")
    parser.add_argument("--cuda-index", default="https://download.pytorch.org/whl/cu128", help="PyTorch wheel index URL")
    args = parser.parse_args()

    engine_dir = os.path.abspath(args.engine_dir)
    venv_dir = os.path.join(engine_dir, ".venv")
    models_dir = os.path.join(engine_dir, "models")
    flux_base = os.path.join(models_dir, "flux_base")
    flux_gguf = os.path.join(models_dir, "flux_gguf")

    os.makedirs(flux_base, exist_ok=True)
    os.makedirs(flux_gguf, exist_ok=True)

    print("FLUX_SETUP_PROGRESS 5", flush=True)
    py = venv_python(venv_dir)
    if not os.path.isfile(py):
        run_step([sys.executable, "-m", "venv", venv_dir], f"Creating isolated Python venv in {venv_dir}")

    print("FLUX_SETUP_PROGRESS 12", flush=True)
    run_step([py, "-m", "pip", "install", "--upgrade", "pip"], "Upgrading pip inside flux_engine/.venv")

    print("FLUX_SETUP_PROGRESS 20", flush=True)
    run_step(
        [py, "-m", "pip", "install", "torch", "torchvision", "--index-url", args.cuda_index],
        "Installing PyTorch + CUDA 12.8 runtime (supports Blackwell sm_120)",
    )

    print("FLUX_SETUP_PROGRESS 40", flush=True)
    run_step(
        [
            py,
            "-m",
            "pip",
            "install",
            "--upgrade-strategy",
            "only-if-needed",
            "safetensors",
            "diffusers>=0.33.1",
            "transformers",
            "accelerate",
            "gguf",
            "pillow",
            "numpy",
            "sentencepiece",
            "protobuf",
            "huggingface_hub",
            "hf_xet",
        ],
        "Installing diffusers, transformers, gguf, and hf_xet",
    )

    print("FLUX_SETUP_PROGRESS 55", flush=True)
    dl_code = r"""
import os, glob
from huggingface_hub import hf_hub_download, snapshot_download

flux_base = r'''__FLUX_BASE__'''
flux_gguf = r'''__FLUX_GGUF__'''

print("FLUX_SETUP_PROGRESS 60", flush=True)
snapshot_download(
    repo_id="cocktailpeanut/xulf-d",
    local_dir=flux_base,
    ignore_patterns=["transformer/*.safetensors", "transformer/*.bin", "*.jpg"],
)
bad_tf = glob.glob(os.path.join(flux_base, "transformer", "*.safetensors")) + glob.glob(os.path.join(flux_base, "transformer", "*.bin"))
assert not bad_tf, f"Unexpected transformer files: {bad_tf}"

print("FLUX_SETUP_PROGRESS 80", flush=True)
gguf_file = hf_hub_download(
    repo_id="city96/FLUX.1-dev-gguf",
    filename="flux1-dev-Q5_K_S.gguf",
    local_dir=flux_gguf,
)
print("FLUX_SETUP_PROGRESS 95", flush=True)
print(f"Downloaded GGUF: {gguf_file}", flush=True)
""".replace("__FLUX_BASE__", flux_base).replace("__FLUX_GGUF__", flux_gguf)

    run_step([py, "-c", dl_code], "Downloading FLUX base encoders/VAE and flux1-dev-Q5_K_S.gguf (~17 GiB)")

    print("FLUX_SETUP_PROGRESS 98", flush=True)
    verify_code = (
        "import torch, diffusers, transformers, gguf; "
        "assert torch.cuda.is_available(), 'CUDA unavailable'; "
        "print('FLUX_ENGINE_READY', torch.__version__, torch.cuda.get_device_name(0))"
    )
    run_step([py, "-c", verify_code], "Verifying CUDA execution in flux_engine")
    print("FLUX_SETUP_PROGRESS 100", flush=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
