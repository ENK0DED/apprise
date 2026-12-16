#!/usr/bin/env python3
"""Generate CLI templates and named service form metadata from Apprise.

Run python -I scripts/gen_url_templates.py [OUTPUT] with upstream installed.
One record per provider keeps reviews of future syncs local to that service.
"""

import json
from pathlib import Path
import sys

import apprise


DEFAULT_OUTPUT = (
    Path(__file__).resolve().parent.parent
    / "crates/apprise-core/src/fields/services.json"
)


def describe(service):
    info = service["details"]
    tokens = info["tokens"]
    args = info["args"]
    owners = {}
    for name, field in tokens.items():
        key = field.get("map_to", name)
        if key not in owners or "group" in field:
            owners[key] = name

    aliases = {}
    types = {}
    defaults = {}
    for name, field in {**args, **tokens}.items():
        key = field.get("map_to", name)
        alias = field.get("alias_of", owners.get(key, name))
        # Slack's token may stand for one access token or three webhook
        # parts. Its destination is resolved when we have the actual value.
        if isinstance(alias, str) and alias != name:
            aliases[name] = alias
        kind = field.get("type", "string").removeprefix("choice:").split(":")[0]
        if field.get("type") == "choice:int":
            types[name] = "choice:int"
        elif kind in ("list", "int", "float", "bool"):
            types[name] = kind
        if name != "schema" and field.get("default") is not None:
            defaults[name] = field["default"]

    return {
        "templates": info["templates"],
        "tokens": sorted(tokens),
        "required": sorted(k for k, v in tokens.items() if v.get("required")),
        "args": sorted(args),
        "groups": {k: v.get("prefix", "+") for k, v in info["kwargs"].items()},
        "defaults": defaults,
        "aliases": aliases,
        "prefixes": {k: v["prefix"] for k, v in tokens.items() if v.get("prefix")},
        "types": types,
    }


def main():
    output = Path(sys.argv[1]) if len(sys.argv) > 1 else DEFAULT_OUTPUT
    details = apprise.Apprise().details(show_requirements=True, show_disabled=True)
    records = {}
    seen = set()
    for service in details["schemas"]:
        names = sorted(
            name.lower()
            for group in ("protocols", "secure_protocols")
            for name in service.get(group) or ()
        )
        if seen.intersection(names):
            raise ValueError(f"duplicate URL scheme in {names}")
        seen.update(names)
        if names:
            records[" ".join(names)] = describe(service)

    rows = [
        json.dumps({key: record}, sort_keys=True, separators=(",", ":"))[1:-1]
        for key, record in sorted(records.items())
    ]
    output.write_text("{\n" + ",\n".join(rows) + "\n}\n", encoding="utf-8")
    print(f"Apprise {apprise.__version__}, {len(rows)} services, {len(seen)} schemes")


if __name__ == "__main__":
    main()
