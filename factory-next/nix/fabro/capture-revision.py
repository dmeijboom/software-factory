import json
from pathlib import Path
import subprocess
import sys

MAX_DIFF = 8 * 1024 * 1024


def git(*args):
    return subprocess.check_output(['git', *args], text=True).strip()


def main():
    head = git('rev-parse', '--verify', 'HEAD^{commit}')
    try:
        target = git('rev-parse', '--verify', 'refs/remotes/origin/HEAD^{commit}')
        base = git('merge-base', target, head)
    except subprocess.CalledProcessError:
        sys.exit('Code review needs origin/HEAD and enough history to find its merge base with HEAD.')
    with subprocess.Popen([
        'git', 'diff', '--binary', '--full-index', '--no-renames', '--no-ext-diff',
        '--no-textconv', '--no-color', '--no-relative', '--ignore-submodules=none',
        '--submodule=short', '--src-prefix=a/', '--dst-prefix=b/', base, head, '--',
    ], stdout=subprocess.PIPE) as diff:
        patch = diff.stdout.read(MAX_DIFF + 1)
        if len(patch) > MAX_DIFF:
            diff.kill()
            sys.exit('Diff exceeds the 8 MiB review limit; no artifacts were written.')
        if diff.wait() != 0:
            sys.exit('Could not generate the commit diff.')
    evidence = Path('review-evidence')
    evidence.mkdir()
    (evidence / 'revision.diff').write_bytes(patch)
    (evidence / 'revision.json').write_text(json.dumps({
        'schema_version': 1, 'base': base, 'head': head, 'diff_bytes': len(patch),
    }) + '\n', encoding='utf-8')


if __name__ == '__main__':
    main()
