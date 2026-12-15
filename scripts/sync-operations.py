#!/usr/bin/env python3
"""Writes the operation table of the KmerHosting API from its OpenAPI document.

Usage: sync-operations.py <openapi.json or https URL> <output operations.json>
       sync-operations.py --check <operations.json>

Each entry: name (the API's own operation name, or its operationId), id (operationId), method,
path, tag, summary, scope (null for public operations), write (needs an Idempotency-Key), path
parameters, query parameters and body fields with their JSON type and whether they are required.
"""

import json
import re
import sys
import urllib.request

METHODS = ("get", "post", "put", "patch", "delete")


def load(source):
    if source.startswith("https://"):
        with urllib.request.urlopen(source, timeout=30) as response:
            return json.load(response)
    with open(source, encoding="utf-8") as handle:
        return json.load(handle)


def resolve(doc, node):
    while isinstance(node, dict) and "$ref" in node:
        target = doc
        for part in node["$ref"].lstrip("#/").split("/"):
            target = target[part]
        node = target
    return node


def schema_type(schema):
    kind = schema.get("type", "object" if "properties" in schema else "string")
    if isinstance(kind, list):
        kind = next((k for k in kind if k != "null"), "string")
    return kind


def operations(doc):
    table = []
    for path, item in doc["paths"].items():
        for method in METHODS:
            op = item.get(method)
            if op is None:
                continue
            parameters = [resolve(doc, p) for p in item.get("parameters", []) + op.get("parameters", [])]
            write = any(p.get("name") == "Idempotency-Key" for p in parameters)
            scope = op.get("x-kmerhosting-scope")
            if scope is None and op.get("security") != []:
                found = re.search(r"`([a-z]+(?::[a-z]+)+)`", op.get("description", ""))
                scope = found.group(1) if found else None
            body = resolve(doc, op.get("requestBody", {}))
            schema = resolve(doc, body.get("content", {}).get("application/json", {}).get("schema", {}))
            required = set(schema.get("required", []))
            fields = [
                {"name": name, "type": schema_type(resolve(doc, spec)), "required": name in required}
                for name, spec in schema.get("properties", {}).items()
            ]
            query = [
                {"name": p["name"], "type": schema_type(p.get("schema", {})), "required": bool(p.get("required"))}
                for p in parameters
                if p.get("in") == "query"
            ]
            table.append(
                {
                    "name": op.get("x-kmerhosting-operation") or op["operationId"],
                    "id": op["operationId"],
                    "method": method.upper(),
                    "path": path,
                    "tag": (op.get("tags") or [""])[0],
                    "summary": op.get("summary", ""),
                    "scope": scope,
                    "write": write,
                    "public": op.get("security") == [],
                    "params": [p["name"] for p in parameters if p.get("in") == "path"],
                    "query": query,
                    "fields": fields,
                }
            )
    names = [op["name"] for op in table]
    duplicates = sorted({n for n in names if names.count(n) > 1})
    if duplicates:
        sys.exit(f"duplicate operation names: {duplicates}")
    return table


def check(path):
    with open(path, encoding="utf-8") as handle:
        table = json.load(handle)
    keys = {"name", "id", "method", "path", "tag", "summary", "scope", "write", "public", "params", "query", "fields"}
    names = set()
    for op in table:
        if set(op) != keys or op["method"] not in [m.upper() for m in METHODS]:
            sys.exit(f"malformed operation: {op}")
        if op["name"] in names:
            sys.exit(f"duplicate operation name: {op['name']}")
        names.add(op["name"])
        for param in op["params"]:
            if "{" + param + "}" not in op["path"]:
                sys.exit(f"{op['name']}: {param} is not in {op['path']}")
    print(f"{len(table)} operations in {path}")


def main():
    if len(sys.argv) == 3 and sys.argv[1] == "--check":
        check(sys.argv[2])
        return
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    table = operations(load(sys.argv[1]))
    with open(sys.argv[2], "w", encoding="utf-8") as handle:
        json.dump(table, handle, indent=1, ensure_ascii=False)
        handle.write("\n")
    print(f"{len(table)} operations written to {sys.argv[2]}")


if __name__ == "__main__":
    main()
