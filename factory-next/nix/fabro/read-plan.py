import json
import pathlib
import re
import sys
import urllib.error
import urllib.parse
import urllib.request

PLAN = 'review-evidence/plan.json'
LIMIT = 64 * 1024 * 6 + 4096


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None


def main(origin, token_file, run_id):
    if not re.fullmatch(r'[0-7][0-9A-HJKMNP-TV-Z]{25}', run_id):
        return 4
    token = pathlib.Path(token_file).read_text().strip()
    if not re.fullmatch(r'fabro_dev_[A-Za-z0-9_-]+', token):
        return 1
    opener = urllib.request.build_opener(NoRedirect())
    run_url = f'{origin}/api/v1/runs/{run_id}'

    def get(path):
        request = urllib.request.Request(run_url + path, headers={'Authorization': f'Bearer {token}'})
        with opener.open(request, timeout=5) as response:
            data = response.read(LIMIT + 1)
            if len(data) > LIMIT:
                raise ValueError('Fabro response too large')
            return data

    try:
        entries = json.loads(get('/artifacts'))['data']
        plans = [entry for entry in entries if entry['node_slug'] == 'plan' and entry['relative_path'] == PLAN]
        if not plans:
            return 4
        # This plan-only graph has exactly one plan attempt. Don't guess if that changes.
        if len(plans) != 1:
            return 1
        plan = plans[0]
        stage = urllib.parse.quote(plan['stage_id'], safe='')
        query = urllib.parse.urlencode(dict(filename=PLAN, retry=plan['retry']))
        sys.stdout.buffer.write(get(f'/stages/{stage}/artifacts/download?{query}'))
    except urllib.error.HTTPError as error:
        return 4 if error.code == 404 else 1
    return 0


try:
    sys.exit(main(*sys.argv[1:]))
except (OSError, ValueError, KeyError, TypeError):
    sys.exit(1)
