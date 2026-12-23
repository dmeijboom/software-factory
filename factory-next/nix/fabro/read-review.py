import json
import pathlib
import re
import sys
import urllib.error
import urllib.parse
import urllib.request

PLAN = 'review-evidence/plan.json'
REVISION = 'review-evidence/revision.json'
DIFF = 'review-evidence/revision.diff'
INDEX_LIMIT = 64 * 1024 * 6 + 4096
METADATA_LIMIT = 4096
DIFF_LIMIT = 8 * 1024 * 1024


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None


def main(origin, token_file, run_id, kind):
    if not re.fullmatch(r'[0-7][0-9A-HJKMNP-TV-Z]{25}', run_id):
        return 4
    token = pathlib.Path(token_file).read_text().strip()
    if not re.fullmatch(r'fabro_dev_[A-Za-z0-9_-]+', token):
        return 1
    opener = urllib.request.build_opener(NoRedirect())
    run_url = f'{origin}/api/v1/runs/{run_id}'

    def get(path, limit):
        request = urllib.request.Request(run_url + path, headers={'Authorization': f'Bearer {token}'})
        with opener.open(request, timeout=5) as response:
            data = response.read(limit + 1)
            if len(data) > limit:
                raise ValueError('Fabro response too large')
            return data

    def download(entry, limit):
        stage = urllib.parse.quote(entry['stage_id'], safe='')
        query = urllib.parse.urlencode(dict(filename=entry['relative_path'], retry=entry['retry']))
        return get(f'/stages/{stage}/artifacts/download?{query}', limit)

    node, required = {'plan': ('plan', [PLAN]), 'revision': ('revision', [REVISION, DIFF])}[kind]
    try:
        entries = json.loads(get('/artifacts', INDEX_LIMIT))['data']
        artifacts = {}
        for entry in entries:
            if entry['node_slug'] == node and entry['relative_path'] in required:
                name = entry['relative_path']
                if name in artifacts:
                    return 1
                artifacts[name] = entry
        if len(artifacts) != len(required):
            return 4
        if kind == 'plan':
            sys.stdout.buffer.write(download(artifacts[PLAN], INDEX_LIMIT))
        else:
            metadata, diff = artifacts[REVISION], artifacts[DIFF]
            if (metadata['stage_id'], metadata['retry']) != (diff['stage_id'], diff['retry']):
                return 1
            revision = download(metadata, METADATA_LIMIT)
            patch = download(diff, DIFF_LIMIT)
            sys.stdout.buffer.write(json.dumps(json.loads(revision), separators=(',', ':')).encode() + b'\n' + patch)
    except urllib.error.HTTPError as error:
        return 4 if error.code == 404 else 1
    return 0


if __name__ == '__main__':
    try:
        sys.exit(main(*sys.argv[1:]))
    except (OSError, ValueError, KeyError, TypeError):
        sys.exit(1)
