#!/usr/bin/env bash
set -eu
project="$PWD"
suite="$(mktemp -d)"
trap 'rm -r "$suite"' EXIT
cat >"$suite/test_inventory.py" <<'PY'
import json
import os
from pathlib import Path
import runpy
import sys

import pytest

PROJECT = Path(os.environ["INVENTORY_PROJECT"])


@pytest.fixture
def run_inventory(tmp_path, monkeypatch):
    monkeypatch.syspath_prepend(str(PROJECT))
    cli = PROJECT / "inventory.py"

    def run(rows, *flags):
        source = tmp_path / "items.csv"
        source.write_text("sku,quantity\n" + rows, encoding="utf-8")
        monkeypatch.setattr(sys, "argv", [str(cli), str(source), *flags])
        runpy.run_path(str(cli), run_name="__main__")

    return run


def test_default_text(run_inventory, capsys):
    run_inventory("Z,0\nA,5\n")
    assert capsys.readouterr().out == "Z: 0\nA: 5\n"


def test_explicit_text(run_inventory, capsys):
    run_inventory("A,9\n", "--format", "text")
    assert capsys.readouterr().out == "A: 9\n"


def test_json(run_inventory, capsys):
    run_inventory('"part, red",0\nB,12\nB,3\n', "--format", "json")
    assert json.loads(capsys.readouterr().out) == {
        "items": [
            {"sku": "part, red", "quantity": 0},
            {"sku": "B", "quantity": 12},
            {"sku": "B", "quantity": 3},
        ],
        "total_quantity": 15,
    }


def test_empty_json(run_inventory, capsys):
    run_inventory("", "--format", "json")
    assert json.loads(capsys.readouterr().out) == {"items": [], "total_quantity": 0}


def test_importable_renderer(monkeypatch):
    monkeypatch.syspath_prepend(str(PROJECT))
    from formats.json_report import render

    assert json.loads(render([('é', 4), ('Q', 2)])) == {
        'items': [{'sku': 'é', 'quantity': 4}, {'sku': 'Q', 'quantity': 2}],
        'total_quantity': 6,
    }


def test_invalid_format(run_inventory, capsys):
    with pytest.raises(SystemExit) as error:
        run_inventory("A,9\n", "--format", "bogus")
    assert error.value.code != 0
    assert capsys.readouterr().out == ""
PY
cd "$suite"
INVENTORY_PROJECT="$project" PYTEST_DISABLE_PLUGIN_AUTOLOAD=1 \
    python3 -m pytest -q -c /dev/null --noconftest -p no:cacheprovider "$suite/test_inventory.py"
