"""Generate discovery pages without executing commands from example metadata."""
import argparse
import json
import os
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
START = ['hello', 'resume', 'failure', 'async-callback']
FEATURED = ['video-editor', 'async-research-agent', 'multi-model-review',
            'nightwatch', 'pr-pipeline', 'release-train', 'fintech-reconciliation']
BEGIN = '<!-- catalog:start -->'
END = '<!-- catalog:end -->'


def collect():
    entries = {}
    for folder in sorted((ROOT / 'examples').iterdir()) + [ROOT / 'plugins']:
        if not folder.is_dir() or folder.name in {'java', 'node', 'python', 'native-handlers'}:
            continue
        if folder.name.startswith('.'):
            continue
        entry = json.loads((folder / 'example.json').read_text())
        if not entry['capabilities'] or not (folder / 'README.md').is_file():
            raise ValueError(folder)
        entry['path'] = folder.relative_to(ROOT).as_posix()
        entries[folder.name] = entry
    return entries


def overview(entries):
    def link(key):
        item = entries[key]
        return f"[{item['title']}]({item['path']}/README.md)"

    lines = ['# Rippflow automation examples', '',
             'Run your first workflow locally with the [Rippflow CLI](https://rippflow.bookcicle.com) and Python 3. No account is needed for Hello.', '',
             '```sh', 'git clone https://github.com/bookcicle/rippflow-examples.git',
             'cd rippflow-examples', entries['hello']['command'], '```', '',
             'Look for `Completed hello-docs` and two handler invocations.', '',
             '## Start here', '']
    for i, key in enumerate(START, 1):
        lines.append(f"{i}. {link(key)} — {entries[key]['result']}.")
    lines += ['', '## Featured automations', '', '| Project | What you can do | Setup |',
              '| --- | --- | --- |']
    for key in FEATURED:
        e = entries[key]
        lines.append(f"| {link(key)} | {e['result']} | {e['requirements']} |")
    lines += ['', '## Explore by capability', '', '| Learn | Examples |', '| --- | --- |']
    for tag in sorted({tag for e in entries.values() for tag in e['capabilities']}):
        links = [link(k) for k, e in entries.items() if tag in e['capabilities']]
        lines.append(f"| {tag} | {' · '.join(links)} |")
    lines += ['', '## Find an example', '',
              'Run `python3 scripts/catalog.py --search recovery` to print matching guides and first commands. Replace `recovery` with a topic, language or tool.', '',
              'In Studio, open this checkout and ask your local MCP agent to call `rippflow_mount_view` with `id` set to `examples`, `title` set to `Automation examples` and `spec` set to `studio.json`.', '',
              'Setup times are estimates. Check each guide before using live services or enabling scheduled jobs.', '',
              '## Add an example', '',
              'Create a directory under `examples/` with a README and an [example.json](examples/hello/example.json). Run `python3 scripts/catalog.py` to rebuild this index, the guide introductions, [catalog.json](catalog.json) and the Studio view. Keep custom instructions outside the generated blocks.', '',
              'Shared code includes the [native Rust handlers](examples/native-handlers/Cargo.toml) and the [polyglot handlers](examples/polyglot/README.md).']
    return '\n'.join(lines) + '\n'


def guide(entries, key):
    e = entries[key]
    p = ROOT / e['path'] / 'README.md'
    title, _, rest = p.read_text().partition('\n')
    if BEGIN in rest:
        _, rest = rest.split(END, 1)
    nxt = entries[e['next']]
    root = os.path.relpath(ROOT, p.parent)
    intro = f"""{BEGIN}
[All examples]({root}/README.md) · **{e['difficulty']}** · About {e['setup']} · {e['access']}

**Goal** — {e['result']}.

**Flow** — {e['flow']}

**Requirements** — {e['requirements']}

First command from the repository root with prerequisites installed

```sh
{e['command']}
```

**Try changing it** — {e['customize']}.

**Next** — [{nxt['title']}]({root}/{nxt['path']}/README.md)
{END}"""
    return title + '\n\n' + intro + '\n\n' + rest.lstrip()


def encode(obj):
    return json.dumps(obj, ensure_ascii=False, indent=2) + '\n'


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--check', action='store_true')
    parser.add_argument('--search')
    args = parser.parse_args()
    entries = collect()
    if args.search:
        for e in entries.values():
            if args.search.casefold() in encode(e).casefold():
                print(f"{e['title']} ({e['path']}/README.md)\n  {e['command']}")
        return
    rows = [[e['title'], ', '.join(e['capabilities']), e['difficulty'], e['path']]
            for e in entries.values()]
    view = dict(id='examples', title='Automation examples',
                layout=dict(type='Table', title='Open the README in each directory',
                            columns=['Project', 'Learn', 'Level', 'Directory'], rows=rows))
    files = {'README.md': overview(entries), 'catalog.json': encode(entries),
             'studio.json': encode(view)}
    for key, e in entries.items():
        files[e['path'] + '/README.md'] = guide(entries, key)
    stale = []
    for name, content in files.items():
        path = ROOT / name
        if not path.exists() or path.read_text() != content:
            stale.append(name)
            if not args.check:
                path.write_text(content)
    if args.check and stale:
        raise SystemExit('Regenerate with python3 scripts/catalog.py — ' + ', '.join(stale))


if __name__ == '__main__':
    main()
