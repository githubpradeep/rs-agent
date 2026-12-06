set -eu
python3 - <<'PY'
from report import readiness
from paired import pending
deps = {"build": ["fetch"], "test": ["build"], "fetch": [], "lint": ["fetch"]}
for complete, ready, blocked in [
    (set(), ["fetch"], 3),
    ({"fetch"}, ["build", "lint"], 1),
    ({"fetch", "build", "stray"}, ["test", "lint"], 0),
    (set(deps), [], 0),
]:
    assert pending(deps, complete) == ready
    assert readiness(deps, complete) == {"ready": ready, "blocked": blocked}
PY
