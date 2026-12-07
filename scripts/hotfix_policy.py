"""Narrow patch authority; owner review binds exact GitHub patches and prerequisites."""
import hashlib
import io
import json
import re
import struct
import tomllib
from uuid import UUID
import zipfile

GOVERNANCE_PATHS = {
    '.github/workflows/ci-release.yml',
    # Historical governance ranges can include the retired workflow.
    '.github/workflows/linux.yml',
    '.github/workflows/beta-release.yml', '.github/workflows/release-promotion.yml',
    'scripts/release_promotion.py', 'scripts/hotfix_policy.py', 'scripts/branch-flow.py',
    'scripts/publish-release.py', 'scripts/publish-beta.py', 'scripts/test.ps1',
    'scripts/package.ps1',
    'scripts/test-release-promotion.py', 'scripts/test-hotfix-policy.py',
    'docs/RELEASE-GOVERNANCE.md', 'docs/HOTFIX-RELEASE-STRATEGY.md',
    '.github/owner-evidence-policy.json', 'scripts/owner_evidence.py',
    'scripts/test-owner-evidence.py', 'docs/OWNER-EVIDENCE.md',
    'docs/SANDBOX-RELEASE-LIFECYCLE.md',
}
# This owner-merged v1.7.1 intent was never published and is now stale; admit only its unchanged historical blob.
STALE_RECOVERY_INTENT_PATH = '.github/release-intents/743ed1d2-247b-4bfd-8ad0-b3bb35356027.json'
STALE_RECOVERY_INTENT_SHA = 'fd21a3df0e5601e0b77afe6ab278d3fe0d5673e7'
STALE_RECOVERY_INTENTS = {
    STALE_RECOVERY_INTENT_PATH: STALE_RECOVERY_INTENT_SHA,
    '.github/release-intents/4422944a-0a2e-450d-8f3d-103ae22eadba.json':
        'd3e330b5b376624a3e158b9ba2ebe5a90acb371f',
}
HOTFIX_FIELDS = {'schema', 'id', 'version', 'channel', 'source', 'baseline_tag',
                'baseline_sha', 'base_sha', 'reviewed_sha', 'commits', 'paths', 'patch_sha256', 'review'}
HOTFIX_RECOVERY_FIELDS = HOTFIX_FIELDS | {'source_pr', 'source_merge_sha'}
WINDOWS_SYS_FEATURE_ADDITIONS = {
    'Win32_System_Diagnostics_Debug',
    'Win32_System_Diagnostics_ToolHelp',
    'Win32_System_RemoteDesktop',
}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def require_governance_file(file):
    path = file['filename']
    if path in STALE_RECOVERY_INTENTS:
        require(file['status'] == 'added' and file['sha'] == STALE_RECOVERY_INTENTS[path]
                and 'previous_filename' not in file,
                'Historical stale recovery intent must remain immutable')
    else:
        require(path in GOVERNANCE_PATHS, 'Non-governance change in stable base: ' + path)


def verify_source(call, sha, data):
    """Compare every tracked source blob; never extract or execute the source ZIP."""
    tree = call(f'/git/trees/{sha}?recursive=1')
    require(tree['truncated'] is False and 0 < len(tree['tree']) < 5000, 'Incomplete source tree evidence')
    expected = {e['path']: e['sha'] for e in tree['tree'] if e['type'] == 'blob' and e['mode'] in ('100644', '100755')}
    require(all(e['type'] == 'tree' or (e['type'] == 'blob' and e['mode'] in ('100644', '100755')) for e in tree['tree']),
            'Unsupported source submodule or symlink')
    end = data.rfind(b'PK\x05\x06', max(0, len(data) - 65557))
    require(end >= 0 and end + 22 <= len(data), 'Invalid source ZIP footer')
    disk, directory_disk, local_count, count, size, offset, comment = struct.unpack_from('<4H2IH', data, end + 4)
    require(disk == directory_disk == 0 and local_count == count and 0 < count < 5000
            and size <= 2 * 1024 * 1024 and offset + size == end and end + 22 + comment == len(data)
            and data[max(0, end - 20):end - 16] != b'PK\x06\x07', 'Source ZIP directory budget exceeded')
    with zipfile.ZipFile(io.BytesIO(data)) as archive:
        entries = archive.infolist()
        names = [e.filename for e in entries if not e.is_dir()]
        require(len(entries) == count and len(names) == len(set(names)) and set(names) == set(expected),
                'Source ZIP inventory differs from exact commit')
        require(sum(e.file_size for e in entries) <= 256 * 1024 * 1024, 'Source expansion budget exceeded')
        for entry in entries:
            require(entry.compress_type in (zipfile.ZIP_STORED, zipfile.ZIP_DEFLATED) and not entry.flag_bits & 1
                    and entry.external_attr >> 16 & 0o170000 != 0o120000, 'Unsupported source ZIP entry')
            if entry.is_dir():
                require(entry.file_size == 0, 'Source directory has payload')
                continue
            digest = hashlib.sha1(b'blob ' + str(entry.file_size).encode() + b'\0')
            count = 0
            with archive.open(entry) as source:
                while chunk := source.read(1024 * 1024):
                    count += len(chunk)
                    require(count <= entry.file_size, 'Source entry exceeds declared size')
                    digest.update(chunk)
            require(count == entry.file_size and digest.hexdigest() == expected[entry.filename], 'Source blob SHA mismatch')


def patch_report(result, base, head, governance=False):
    require(result['status'] == 'ahead' and result['base_commit']['sha'] == base
            and result['merge_base_commit']['sha'] == base, 'Source must descend from authorized base')
    commits, files = result['commits'], result['files']
    require(0 < len(commits) == result['total_commits'] < 100 and 0 < len(files) < 100,
            'Incomplete or oversized patch evidence')
    previous = base
    seen = {base}
    for commit in commits:
        parents = [p['sha'] for p in commit['parents']]
        require(re.fullmatch('[a-f0-9]{40}', commit['sha']) and commit['sha'] not in seen
                and (0 < len(parents) <= 2 and set(parents) <= seen if governance else parents == [previous]),
                'Nonlinear or unrelated commits require separate review')
        previous = commit['sha']
        seen.add(previous)
    require(previous == head, 'Incomplete source commit history')
    records = []
    for file in files:
        path = file['filename']
        require(file['status'] in ('added', 'modified', 'removed') and 'previous_filename' not in file
                and re.fullmatch('[a-f0-9]{40}', file['sha']) and isinstance(file.get('patch'), str)
                and file['patch'], 'Missing patch or ambiguous file evidence')
        if governance:
            require_governance_file(file)
        else:
            allowed = path in {'Cargo.toml', 'Cargo.lock', 'README.md', 'CHANGELOG.md', 'desktop/CHANGELOG.txt'} or (
                path.startswith(('src/', 'desktop/', 'tests/'))
                or re.fullmatch(r'scripts/test-[A-Za-z0-9_.-]+', path)
                or re.fullmatch(r'docs/RELEASE-[0-9]+\.[0-9]+\.[0-9]+\.md', path))
            require(allowed, 'Unexpected hotfix path: ' + path)
            added = '\n'.join(line[1:] for line in file['patch'].splitlines()
                              if line.startswith('+') and not line.startswith('+++'))
            require(not re.search(r'identity[_-]poc|machine[_-]?key|premium|licensing|license[_-]?backend|device[_-]?(?:activation|identity)|provisioning|stripe|payment',
                                  path + '\n' + added, re.I), 'Premium/experimental content requires rejection: ' + path)
            require(not path.endswith(('.csproj', 'packages.lock.json')), 'Dependency changes require separate authorization')
        records.append({k: file[k] for k in ('filename', 'status', 'sha', 'patch')})
    records.sort(key=lambda item: item['filename'])
    require(len({f['filename'] for f in records}) == len(records), 'Duplicate patch paths')
    digest = hashlib.sha256(json.dumps(records, sort_keys=True, separators=(',', ':')).encode()).hexdigest()
    return dict(commits=[c['sha'] for c in commits], paths=[f['filename'] for f in records], patch_sha256=digest)


def governance_history(call, baseline, base):
    if base == baseline:
        return
    report = patch_report(call(f'/compare/{baseline}...{base}?per_page=100'), baseline, base, governance=True)
    for commit in report['commits']:
        changed = call(f'/commits/{commit}?per_page=100')['files']
        require(len(changed) < 100, 'Application changes hidden in stable governance history')
        for file in changed:
            require_governance_file(file)
            previous = file.get('previous_filename', file['filename'])
            require(previous == file['filename'] or previous in GOVERNANCE_PATHS,
                    'Application changes hidden in stable governance history')


def hotfix_report(call, base, reviewed):
    report = patch_report(call(f'/compare/{base}...{reviewed}?per_page=100'), base, reviewed)
    previous = base
    for sha in report['commits']:
        commit = call(f'/commits/{sha}?per_page=100')
        require(commit['sha'] == sha, 'Wrong individual commit evidence')
        patch_report(dict(status='ahead', base_commit={'sha': previous}, merge_base_commit={'sha': previous},
                          total_commits=1, commits=[commit], files=commit['files']), previous, sha)
        # The comparison uses the hotfix commit as base. A behind dev does not contain it.
        require(call(f'/compare/{sha}...dev')['status'] in ('behind', 'diverged'),
                'Premium dev commit cannot enter hotfix history')
        previous = sha
    return report


def normalize_windows_sys_features(before, after):
    old = before.get('target', {}).get('cfg(windows)', {}).get('dependencies', {}).get('windows-sys')
    new = after.get('target', {}).get('cfg(windows)', {}).get('dependencies', {}).get('windows-sys')
    if old == new:
        return
    require(isinstance(old, dict) and isinstance(new, dict),
            'Cargo.toml dependency changes require separate authorization')
    require(old.get('version') == new.get('version') == '0.61',
            'windows-sys dependency version changes require separate authorization')
    old_features = old.get('features', [])
    new_features = new.get('features', [])
    require(isinstance(old_features, list) and isinstance(new_features, list)
            and all(isinstance(item, str) for item in old_features + new_features)
            and len(old_features) == len(set(old_features))
            and len(new_features) == len(set(new_features)),
            'Invalid windows-sys feature list')
    old_set, new_set = set(old_features), set(new_features)
    require(old_set <= new_set and new_set - old_set <= WINDOWS_SYS_FEATURE_ADDITIONS,
            'Unapproved windows-sys feature change')
    normalized = new.copy()
    if 'features' in old:
        normalized['features'] = old['features']
    else:
        normalized.pop('features', None)
    after['target']['cfg(windows)']['dependencies']['windows-sys'] = normalized


def check_branch_flow(event, call):
    """Read-only PR admission; successful admission never authorizes publication."""
    from release_promotion import REPO, content
    if 'pull_request' not in event:
        return 'ordinary-ci'
    pr = event['pull_request']
    base, head = pr['base'], pr['head']
    branch = head['ref']
    if base['ref'] == 'dev':
        require(branch.startswith(('feature/', 'fix/', 'codex/')), 'Feature/fix/codex branches target dev')
        return 'development'
    require(base['ref'] == 'main' and head['repo']['full_name'] == REPO, 'Official main PR required')
    if branch == 'dev':
        return 'feature-promotion'
    recovery_branch = re.fullmatch(r'hotfix-intent/[0-9]+\.[0-9]+\.[0-9]+', branch)
    recovery_governance = branch == 'codex/hotfix-recovery-governance'
    owner_evidence_enrollment = branch in (
        'codex/phase-d-owner-evidence-enrollment-20261020', 'codex/unattended-release-promotion')
    require(branch == 'codex/hotfix-release-lane'
            or re.fullmatch(r'hotfix/[0-9]+\.[0-9]+\.[0-9]+', branch)
            or recovery_branch or recovery_governance or owner_evidence_enrollment,
            'Unauthorized main source branch')
    latest = call('/releases/latest')
    tag = latest['tag_name']
    require(not latest['draft'] and not latest['prerelease'] and re.fullmatch(r'v[0-9]+\.[0-9]+\.[0-9]+', tag),
            'Verified published stable required')
    obj = call('/git/ref/tags/' + tag)['object']
    if obj['type'] == 'tag': obj = call('/git/tags/' + obj['sha'])['object']
    require(obj['type'] == 'commit', 'Stable tag must resolve to commit')
    baseline = obj['sha']
    if owner_evidence_enrollment:
        # The enrollment branch starts at current main; validate only its governance delta.
        governance_history(call, base['sha'], head['sha'])
        return 'governance-only'
    if branch == 'codex/hotfix-release-lane':
        governance_history(call, baseline, head['sha'])
        require(tomllib.loads(content(call, 'Cargo.toml', head['sha']))['package']['version'] == tag[1:],
                'Governance migration must retain stable version')
        return 'governance-only'
    numbers = list(map(int, tag[1:].split('.')))
    numbers[2] += 1
    expected_version = '.'.join(map(str, numbers))
    if recovery_governance:
        governance_history(call, base['sha'], head['sha'])
        base_version = tomllib.loads(content(call, 'Cargo.toml', base['sha']))['package']['version']
        head_version = tomllib.loads(content(call, 'Cargo.toml', head['sha']))['package']['version']
        require(base_version == head_version == expected_version,
                'Recovery governance must preserve the exact already-merged hotfix version')
        return 'governance-only'
    if recovery_branch:
        require(branch == 'hotfix-intent/' + expected_version, 'Recovery intent must target next stable PATCH')
        head_sha = head['sha']
        final = call(f'/commits/{head_sha}?per_page=100')
        files = final['files']
        require(len(files) == 1 and files[0]['status'] == 'added'
                and files[0]['filename'].startswith('.github/release-intents/')
                and [p['sha'] for p in final['parents']] == [base['sha']],
                'Recovery PR must add one intent in one commit directly on the source merge')
        path = files[0]['filename']
        intent = json.loads(content(call, path, head_sha), object_pairs_hook=lambda pairs: _unique_pairs(pairs))
        require(isinstance(intent, dict) and type(intent.get('schema')) is int and intent['schema'] == 3,
                'Recovery intent schema 3 required')
        result = verify_hotfix_recovery(call, intent, pr, None, path, head_sha, content)
        return json.dumps(dict(commits=result['commits'], paths=result['paths'],
                               patch_sha256=result['patch_sha256'], source_pr=intent['source_pr'],
                               source_merge_sha=intent['source_merge_sha'],
                               semantic_review='Owner must inspect the exact previously merged hotfix patch and recovery binding'),
                          sort_keys=True)
    require(branch == 'hotfix/' + '.'.join(map(str, numbers)), 'Hotfix branch must target next patch')
    governance_history(call, baseline, base['sha'])
    reviewed = head['sha']
    final = call(f'/commits/{reviewed}?per_page=100')
    files = final['files']
    if len(files) == 1 and files[0]['filename'].startswith('.github/release-intents/'):
        require(files[0]['status'] == 'added' and len(final['parents']) == 1, 'Fresh intent-only final commit required')
        reviewed = final['parents'][0]['sha']
    report = hotfix_report(call, base['sha'], reviewed)
    return json.dumps(dict(report, semantic_review='Owner must inspect full blobs, bug scope and cherry-pick prerequisites'), sort_keys=True)


def _unique_pairs(pairs):
    result = dict(pairs)
    require(len(result) == len(pairs), 'Duplicate intent JSON fields')
    return result


def verify_hotfix(call, intent, pr, merge, path, source, content):
    require(set(intent) == HOTFIX_FIELDS and type(intent['schema']) is int and intent['schema'] == 2
            and intent['source'] == 'hotfix', 'Invalid hotfix intent contract')
    for field in ('baseline_sha', 'base_sha', 'reviewed_sha'):
        require(isinstance(intent[field], str) and re.fullmatch('[a-f0-9]{40}', intent[field]), 'Invalid hotfix identity')
    tag, baseline, base, reviewed = (intent[k] for k in ('baseline_tag', 'baseline_sha', 'base_sha', 'reviewed_sha'))
    require(isinstance(tag, str) and re.fullmatch(r'v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)', tag),
            'Published stable baseline required')
    numbers = list(map(int, tag[1:].split('.')))
    numbers[2] += 1
    require(intent['version'] == '.'.join(map(str, numbers)), 'Hotfix must increment published stable PATCH only')
    release = call('/releases/tags/' + tag)
    require(release['tag_name'] == tag and not release['draft'] and not release['prerelease'], 'Unpublished baseline')
    obj = call('/git/ref/tags/' + tag)['object']
    if obj['type'] == 'tag': obj = call('/git/tags/' + obj['sha'])['object']
    require(obj['type'] == 'commit' and obj['sha'] == baseline, 'Stable baseline tag mismatch')
    latest = call('/releases/latest')
    require(not latest['draft'] and not latest['prerelease']
            and latest['tag_name'] in (tag, 'v' + intent['version']), 'Stale hotfix baseline')
    head = pr['head']['sha']
    require(pr['head']['ref'] == 'hotfix/' + intent['version'] and pr['base']['sha'] == base
            and [p['sha'] for p in merge['parents']] == [base, head], 'Hotfix merge must preserve authorized base and head')
    final = call(f'/commits/{head}?per_page=100')
    require(merge['commit']['tree']['sha'] == final['commit']['tree']['sha'], 'Merged tree differs from reviewed hotfix head')
    require([p['sha'] for p in final['parents']] == [reviewed]
            and [(f['filename'], f['status']) for f in final['files']] == [(path, 'added')],
            'Final hotfix commit must add only the reviewed intent')
    governance_history(call, baseline, base)
    report = hotfix_report(call, base, reviewed)
    require(all(report[k] == intent[k] for k in report), 'Intent does not match exact reviewed patch/commits')
    review = intent['review']
    require(isinstance(review, dict) and set(review) == {'bug', 'dependencies', 'premium_excluded'}
            and review['premium_excluded'] is True
            and all(isinstance(review[k], str) and len(review[k].strip()) >= 20 for k in ('bug', 'dependencies')),
            'Owner semantic/dependency review required; partial cherry-picks need prerequisites reviewed')
    for name in ('Cargo.toml', 'Cargo.lock'):
        before = tomllib.loads(content(call, name, base))
        after = tomllib.loads(content(call, name, source))
        if name == 'Cargo.toml':
            require(before['package']['version'] == tag[1:] and after['package']['version'] == intent['version'],
                    'Hotfix manifest version mismatch')
            after['package']['version'] = before['package']['version']
            normalize_windows_sys_features(before, after)
        else:
            old = next(p for p in before['package'] if p['name'] == 'rolauncher')
            new = next(p for p in after['package'] if p['name'] == 'rolauncher')
            require(old['version'] == tag[1:] and new['version'] == intent['version'], 'Hotfix lock version mismatch')
            new['version'] = old['version']
        require(before == after, 'Dependency changes require separate authorization')
    return intent


def verify_hotfix_recovery(call, intent, pr, merge, path, source, content):
    """Bind an intent-only follow-up PR to one exact owner-merged hotfix PR."""
    require(set(intent) == HOTFIX_RECOVERY_FIELDS and type(intent['schema']) is int
            and intent['schema'] == 3 and intent['source'] == 'hotfix-recovery'
            and intent['channel'] == 'stable', 'Invalid hotfix recovery intent contract')
    require(isinstance(intent['id'], str) and str(UUID(intent['id'], version=4)) == intent['id']
            and path == '.github/release-intents/' + intent['id'] + '.json', 'Invalid recovery intent identity')
    require(type(intent['source_pr']) is int and intent['source_pr'] > 0,
            'Invalid original hotfix PR identity')
    for field in ('baseline_sha', 'base_sha', 'reviewed_sha', 'source_merge_sha'):
        require(isinstance(intent[field], str) and re.fullmatch('[a-f0-9]{40}', intent[field]),
                'Invalid hotfix recovery commit identity')
    tag, baseline, base, reviewed = (intent[k] for k in
                                     ('baseline_tag', 'baseline_sha', 'base_sha', 'reviewed_sha'))
    require(isinstance(tag, str) and re.fullmatch(
        r'v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)', tag),
        'Published stable baseline required')
    numbers = list(map(int, tag[1:].split('.')))
    numbers[2] += 1
    require(isinstance(intent['version'], str)
            and intent['version'] == '.'.join(map(str, numbers)),
            'Hotfix recovery must increment published stable PATCH only')
    release = call('/releases/tags/' + tag)
    require(release['tag_name'] == tag and not release['draft'] and not release['prerelease'],
            'Unpublished baseline')
    obj = call('/git/ref/tags/' + tag)['object']
    if obj['type'] == 'tag': obj = call('/git/tags/' + obj['sha'])['object']
    require(obj['type'] == 'commit' and obj['sha'] == baseline, 'Stable baseline tag mismatch')
    latest = call('/releases/latest')
    require(not latest['draft'] and not latest['prerelease']
            and latest['tag_name'] in (tag, 'v' + intent['version']), 'Stale hotfix recovery baseline')

    owner = call('')['owner']
    require(owner['login'] == 'oangsa' and owner['type'] == 'User', 'Unexpected repository owner')
    original = call(f'/pulls/{intent["source_pr"]}')
    source_merge_sha = intent['source_merge_sha']
    require(original['merged'] is True and original['merge_commit_sha'] == source_merge_sha
            and original['base']['ref'] == 'main' and original['base']['sha'] == base
            and original['base']['repo']['full_name'] == 'oangsa/RoLauncher'
            and original['head']['ref'] == 'hotfix/' + intent['version']
            and original['head']['repo']['full_name'] == 'oangsa/RoLauncher'
            and (original.get('merged_by') or {}).get('id') == owner['id'],
            'Exact owner-merged source hotfix PR required')
    source_merge = call(f'/commits/{source_merge_sha}?per_page=100')
    original_head = original['head']['sha']
    require(isinstance(original_head, str) and re.fullmatch('[a-f0-9]{40}', original_head),
            'Invalid original source head')
    source_head = call(f'/commits/{original_head}?per_page=100')
    require([p['sha'] for p in source_merge['parents']] == [base, original_head]
            and source_merge['commit']['tree']['sha'] == source_head['commit']['tree']['sha'],
            'Original hotfix merge must preserve its exact reviewed source tree')
    if original_head != reviewed:
        # Reauthorize a malformed digest without editing its immutable schema-2 envelope.
        files = source_head['files']
        require([p['sha'] for p in source_head['parents']] == [reviewed]
                and len(files) == 1 and files[0]['status'] == 'added',
                'Original intent envelope must add only one file directly after reviewed source')
        old_path = files[0]['filename']
        old = json.loads(content(call, old_path, original_head), object_pairs_hook=_unique_pairs)
        require(isinstance(old, dict) and set(old) == HOTFIX_FIELDS
                and type(old['schema']) is int and old['schema'] == 2 and old['source'] == 'hotfix',
                'Original envelope must be an exact schema-2 hotfix intent')
        require(isinstance(old['id'], str) and str(UUID(old['id'], version=4)) == old['id']
                and old_path == '.github/release-intents/' + old['id'] + '.json',
                'Original intent identity mismatch')
        require(len(call(f'/commits?path={old_path}&sha={original_head}&per_page=2')) == 1,
                'Original intent path was edited or reused')
        require(all(old[k] == intent[k] for k in HOTFIX_FIELDS - {'schema', 'source', 'id', 'patch_sha256'})
                and isinstance(old['patch_sha256'], str)
                and re.fullmatch('[a-f0-9]{64}', old['patch_sha256'])
                and old['patch_sha256'] != intent['patch_sha256'],
                'Recovery may correct only the original patch digest')
    governance_history(call, baseline, base)
    report = hotfix_report(call, base, reviewed)
    require(all(report[k] == intent[k] for k in report),
            'Recovery intent does not match exact original hotfix patch/commits')
    review = intent['review']
    require(isinstance(review, dict) and set(review) == {'bug', 'dependencies', 'premium_excluded'}
            and review['premium_excluded'] is True
            and all(isinstance(review[k], str) and len(review[k].strip()) >= 20
                    for k in ('bug', 'dependencies')),
            'Owner semantic/dependency review required; partial cherry-picks need prerequisites reviewed')

    pr_head = pr['head']['sha']
    recovery_base = pr['base']['sha']
    require(isinstance(recovery_base, str) and re.fullmatch('[a-f0-9]{40}', recovery_base),
            'Invalid recovery PR base identity')
    if recovery_base != source_merge_sha:
        governance_history(call, source_merge_sha, recovery_base)
    require(pr['head']['ref'] == 'hotfix-intent/' + intent['version']
            and re.fullmatch('[a-f0-9]{40}', pr_head)
            and (merge is not None or pr_head == source)
            and pr['head']['repo']['full_name'] == 'oangsa/RoLauncher'
            and pr['base']['ref'] == 'main'
            and pr['base']['repo']['full_name'] == 'oangsa/RoLauncher',
            'Recovery intent PR must be based on official main after the exact source hotfix merge')
    final = call(f'/commits/{pr_head}?per_page=100')
    require([p['sha'] for p in final['parents']] == [recovery_base]
            and [(f['filename'], f['status']) for f in final['files']] == [(path, 'added')],
            'Recovery source commit must add only the fresh intent directly on its reviewed main base')
    if merge is not None:
        require([p['sha'] for p in merge['parents']] == [recovery_base, pr_head]
                and merge['commit']['tree']['sha'] == final['commit']['tree']['sha'],
                'Recovery intent merge must preserve its exact reviewed tree and source parent')

    for name in ('Cargo.toml', 'Cargo.lock'):
        before = tomllib.loads(content(call, name, base))
        after = tomllib.loads(content(call, name, source_merge_sha))
        if name == 'Cargo.toml':
            require(before['package']['version'] == tag[1:]
                    and after['package']['version'] == intent['version'],
                    'Hotfix source manifest version mismatch')
            after['package']['version'] = before['package']['version']
            normalize_windows_sys_features(before, after)
        else:
            old = next(p for p in before['package'] if p['name'] == 'rolauncher')
            new = next(p for p in after['package'] if p['name'] == 'rolauncher')
            require(old['version'] == tag[1:] and new['version'] == intent['version'],
                    'Hotfix source lock version mismatch')
            new['version'] = old['version']
        require(before == after, 'Hotfix dependency changes require separate authorization')
        require(content(call, name, recovery_base) == content(call, name, source_merge_sha)
                and content(call, name, source) == content(call, name, source_merge_sha),
                'Recovery intent changed hotfix package metadata')
    return intent

