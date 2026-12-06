from paired import pending


def readiness(dependencies, completed):
    """Return the next ready tasks and the number of blocked unfinished tasks."""
    ready = pending(dependencies, completed)
    return {"ready": ready, "blocked": len(dependencies) - len(ready)}
