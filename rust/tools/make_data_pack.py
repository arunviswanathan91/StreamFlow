"""Build the StreamFLOW data pack: the files the app's "Download data" installs.

    python make_data_pack.py OUT_DIR VERSION --dyes DYES.json [DYES.json ...] --products PRODUCTS.json

Each dye file becomes dyes-N.json (record ids dropped, compact JSON) and installs into
Documents\\StreamFLOW\\dye library\\StreamFLOW dye database; the product list becomes antibody-products.json in
Documents\\StreamFLOW\\antibody products. Every file is zlib-compressed (.z). streamflow-data.json lists each file
with its SHA-256 (of the .z as downloaded) and its unpacked size; the app checks both before it installs anything.

Upload streamflow-data.json and the .z files as the assets of the GitHub release tagged "data".
"""
import argparse
import hashlib
import json
import os
import zlib


def strip_ids(x):
    """Drops the record and spectrum ids of the files the pack was made from: the app never uses them."""
    if isinstance(x, list):
        return [strip_ids(v) for v in x]
    if isinstance(x, dict):
        return {k: strip_ids(v) for k, v in x.items() if k not in ("id", "spectrum_id")}
    return x


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("out")
    ap.add_argument("version")
    ap.add_argument("--dyes", nargs="+", required=True)
    ap.add_argument("--products", required=True)
    a = ap.parse_args()
    os.makedirs(a.out, exist_ok=True)
    jobs = [(p, f"dyes-{i + 1}.json", "dye library/StreamFLOW dye database", True) for i, p in enumerate(a.dyes)]
    jobs.append((a.products, "antibody-products.json", "antibody products", False))
    files = []
    for src, name, folder, strip in jobs:
        with open(src, encoding="utf-8") as f:
            data = json.load(f)
        if strip:
            data = strip_ids(data)
        raw = json.dumps(data, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
        packed = zlib.compress(raw, 9)
        with open(os.path.join(a.out, name + ".z"), "wb") as f:
            f.write(packed)
        files.append({"file": name + ".z", "install": f"{folder}/{name}", "bytes": len(raw), "sha256": hashlib.sha256(packed).hexdigest()})
        print(f"{name}: {len(raw) / 1e6:.1f} MB, packed {len(packed) / 1e6:.1f} MB")
    manifest = {"format": 1, "name": "StreamFLOW data pack", "version": a.version, "files": files}
    with open(os.path.join(a.out, "streamflow-data.json"), "w", encoding="utf-8") as f:
        json.dump(manifest, f, indent=1)
    print(f"streamflow-data.json: version {a.version}, {len(files)} files")


if __name__ == "__main__":
    main()
