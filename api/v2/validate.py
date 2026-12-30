"""Check the published contract and its inline and named examples."""

from pathlib import Path

import yaml
from openapi_schema_validator import OAS30Validator, oas30_format_checker
from openapi_spec_validator import validate


def examples(node, path=""):
    if isinstance(node, list):
        for i, item in enumerate(node):
            yield from examples(item, f"{path}/{i}")
    elif isinstance(node, dict):
        # A schema carries its own example. Media types, parameters and
        # headers declare the schema next to the example instead.
        if "example" in node:
            yield path, node.get("schema", node), node["example"]
        if "schema" in node:
            for name, example in node.get("examples", {}).items():
                yield f"{path}/{name}", node["schema"], example["value"]
        for key, item in node.items():
            if key not in ("example", "examples"):
                yield from examples(item, f"{path}/{key}")


def main():
    doc = yaml.safe_load(Path(__file__).with_name("openapi.yaml").read_text())
    validate(doc)
    count = 0
    for path, schema, value in examples(doc):
        # Resolve local references against the complete component catalog.
        validator = OAS30Validator(
            {**schema, "components": doc["components"]},
            format_checker=oas30_format_checker,
        )
        for error in validator.iter_errors(value):
            raise ValueError(f"{path} {error.json_path}: {error.message}")
        count += 1
    print(f"Validated OpenAPI {doc['openapi']} and {count} examples")


if __name__ == "__main__":
    main()
