import json
import pathlib
import re
import subprocess
import sys
import tarfile
import tempfile


def git(*args):
    return subprocess.check_output(['git', *args], text=True).strip()


kind, argument, viewer, *remote = sys.argv[1:]
if kind not in ('plan', 'plan-preview', 'codex') or not argument:
    sys.exit('Expected a workflow and a ticket or goal')
if not re.fullmatch(r'http://[a-zA-Z0-9.-]+:8411', viewer):
    sys.exit('Invalid Factory Next viewer URL')
root = git('rev-parse', '--show-toplevel')
if git('status', '--porcelain', '--untracked-files=normal'):
    sys.exit('Commit worktree changes before submitting; unpushed commits are supported.')
origin = git('remote', 'get-url', 'origin')
if not re.fullmatch(r'(?:https://github\.com/|git@github\.com:|ssh://git@github\.com/)[a-zA-Z0-9_.-]+/[a-zA-Z0-9_.-]+', origin):
    sys.exit('Remote Fabro currently requires a GitHub origin for this workflow.')
base = git('rev-parse', 'HEAD')
goal = argument.encode() if kind == 'codex' else pathlib.Path(argument).read_bytes()
if not goal.strip():
    sys.exit('The ticket or goal is empty.')
with tempfile.TemporaryDirectory() as work:
    work = pathlib.Path(work)
    (work / 'request.json').write_text(json.dumps(dict(origin=origin, base=base, viewer=viewer)))
    (work / 'goal').write_bytes(goal)
    subprocess.run(['git', 'bundle', 'create', str(work / 'source.bundle'), 'HEAD'], cwd=root, check=True)
    with tarfile.open(work / 'request.tar', 'w') as archive:
        for name in ('request.json', 'goal', 'source.bundle'):
            archive.add(work / name, arcname=name)
    with (work / 'request.tar').open('rb') as request:
        result = subprocess.run([*remote, 'submit', kind], stdin=request)
    sys.exit(result.returncode)
