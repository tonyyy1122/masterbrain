"""Collects the licences of every library that is built into masterbrain.

python3 -I notices.py <file to write>, in the repository's folder, after a build.
"""
import json
import pathlib
import subprocess
import sys

meta = json.loads(subprocess.run(["cargo", "metadata", "--locked", "--format-version", "1"], check=True, capture_output=True).stdout)
used = {n["id"] for n in meta["resolve"]["nodes"]} - set(meta["workspace_members"])
out, bare = [], []
for p in sorted((p for p in meta["packages"] if p["id"] in used), key=lambda p: (p["name"], p["version"])):
    folder = pathlib.Path(p["manifest_path"]).parent
    names = ("license", "licence", "copying", "notice", "copyright")
    texts = [f.read_text("utf-8", "replace").strip() for f in sorted(folder.iterdir()) if f.is_file() and f.name.lower().startswith(names)]
    if not texts:
        bare.append(p["name"])
    head = f"{p['name']} {p['version']}\n{p['license'] or p['license_file']}\n{p['repository'] or ''}\n{', '.join(p['authors'])}"
    out.append("\n\n".join([head, *texts]))
pathlib.Path(sys.argv[1]).write_text(("\n\n" + "=" * 78 + "\n\n").join(out) + "\n", "utf-8")
print(f"{len(out)} libraries; without a licence file of their own: {', '.join(bare) or 'none'}")
