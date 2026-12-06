def pending(dependencies, completed):
    """Return ready unfinished tasks in their original input order."""
    return [task for task, needs in dependencies.items() if not needs]
