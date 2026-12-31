"""Rebuild the v1 route tables from Broom's utoipa annotations."""
from collections import defaultdict
from datetime import date
from pathlib import Path
import re

root = Path(__file__).resolve().parents[1]
page = root / "docs/docs/api/v1.md"
marker = "<!-- generated routes -->"
intro, previous = page.read_text(encoding="utf-8").split(marker)
groups = defaultdict(list)
seen = set()
for source in sorted((root / "mgmt/src").rglob("*.rs")):
    text = source.read_text(encoding="utf-8")
    for annotation in text.split("#[utoipa::path(")[1:]:
        match = re.match(
            r'\s*(\w+),\s*path\s*=\s*"([^"]+)",\s*tag\s*=\s*"([^"]+)"',
            annotation,
        )
        if not match:
            raise ValueError(f"Unrecognized route annotation in {source}")
        method, path, tag = match.groups()
        if (path, method) in seen:
            raise ValueError(f"Duplicate {method} {path}")
        seen.add((path, method))
        groups[tag].append((path, method.upper()))

if not groups:
    raise ValueError("No route annotations found")
lines = ["", f"{len(seen)} operations in {len(groups)} categories.", ""]
for tag in sorted(groups):
    anchor = tag.lower().replace(" ", "-")
    lines.append(f"- [{tag}](#{anchor})")
for tag, routes in sorted(groups.items()):
    lines.extend(["", f"### {tag}", "", "| Method | Path |", "| --- | --- |"])
    lines.extend(f"| {method} | `{path}` |" for path, method in sorted(routes))
catalog = "\n".join(lines) + "\n"
if catalog != previous:
    intro = re.sub(r"(?m)^last_modified_at: .*", f"last_modified_at: {date.today()}", intro)
    page.write_text(intro + marker + catalog, encoding="utf-8", newline="\n")
