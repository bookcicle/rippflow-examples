"""Generate discovery pages without executing commands from example metadata."""
import argparse
import json
import os
import re
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
START = ['hello', 'resume', 'failure', 'async-callback']
FEATURED = ['video-editor', 'async-research-agent', 'multi-model-review',
            'nightwatch', 'software-quality', 'pr-pipeline', 'release-train', 'fintech-reconciliation']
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


PATHS = [
    ("Edit recordings", ["media", "video-editor"], "Try simulated clips before processing an OBS recording."),
    ("Build an AI review process", ["local-async-tools", "multi-model-review", "async-research-agent"], "Wait for workers, compare their results and require approval."),
    ("Maintain a codebase", ["nightwatch", "software-quality", "pr-pipeline", "release-train"], "Schedule maintenance, review changes and coordinate releases."),
    ("Process data safely", ["fintech-reconciliation", "scoped-iam", "s3-pipeline"], "Retry a single statement before connecting a storage service."),
    ("Run your own code", ["polyglot", "edge-native", "studio-certification"], "Compare native language handlers with portable WASM."),
]

SCENARIOS = [
    ("01-invoice-processing", "Process invoices", "Catch duplicates and require approval for large payments."),
    ("02-insurance-claims", "Assess insurance claims", "Combine damage and fraud checks before deciding a claim."),
    ("03-legal-document-review", "Review contracts", "Redact sensitive data and route clauses to a reviewer."),
    ("04-ai-enrichment-pipeline", "Enrich data with AI", "Respect rate limits and switch providers after throttling."),
    ("05-customer-onboarding", "Onboard customers", "Undo workspace setup if identity verification fails."),
    ("06-recurring-operational-reporting", "Schedule reports", "Collect regional results and recover a missed schedule."),
    ("07-production-scale-simulation", "Simulate a million submissions", "Compare quotas and worker capacity with simulated traffic."),
]


def pathways(entries, base):
    def link(key):
        e = entries[key]
        return f"[{e['title']}]({base}{e['path']}/README.md)"

    lines = ["## Choose a learning path", "",
             "Pick a goal and follow the links from left to right.", ""]
    for title, keys, description in PATHS:
        lines += [f"**{title}** — {description}", "",
                  " → ".join(map(link, keys)), ""]
    lines += ["## Business workflows", "",
              "Use local fixtures without cloud credentials. Each guide includes a prompt you can adapt and commands to try.", "",
              "| Task | What to look for |", "| --- | --- |"]
    for folder, title, description in SCENARIOS:
        path = f"examples/local-parity-reference/{folder}/README.md"
        if not (ROOT / path).is_file():
            raise ValueError(path)
        lines.append(f"| [{title}]({base}{path}) | {description} |")
    return lines


def directory(entries):
    lines = ["# Find an automation", "",
             "[Run Hello](hello/README.md) · [Browse by capability](../README.md#explore-by-capability) · [Studio plugins](../plugins/README.md)", ""]
    lines += pathways(entries, "../")
    lines += ["", "## All guides", "",
              "Times are setup estimates. Start with local validation before connecting live services.", ""]
    for level in ("Starter", "Intermediate", "Advanced"):
        lines += [f"### {level}", "", "| Guide | Flow | Setup |", "| --- | --- | --- |"]
        for key in START + sorted(set(entries) - set(START)):
            e = entries[key]
            if e['difficulty'] == level:
                lines.append(f"| [{e['title']}](../{e['path']}/README.md) | {e['flow']} | {e['requirements']} · {e['setup']} |")
        lines.append("")
    return "\n".join(lines)


def overview(entries):
    def link(key):
        item = entries[key]
        return f"[{item['title']}]({item['path']}/README.md)"

    lines = ['# Rippflow automation examples', '',
             '[Start here](#start-here) · [Choose a learning path](#choose-a-learning-path) · [Business workflows](#business-workflows) · [Browse by capability](#explore-by-capability) · [All guides by difficulty](examples/README.md#all-guides)', '',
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
    lines += [''] + pathways(entries, '')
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
    command = e["command"]
    if "validate" in command:
        action = "Validate the configuration"
    elif "unittest" in command:
        action = "Run the tests"
    elif command.startswith("cargo") and "rippflow dev" not in command:
        action = "Build the handlers"
    else:
        action = "Run locally"
    intro = f"""{BEGIN}
[All guides]({root}/examples/README.md#all-guides) · [By capability]({root}/README.md#explore-by-capability) · **{e['difficulty']}** · {e['setup']} · {e['access']}

**Goal** — {e['result']}.

**Flow** — {e['flow']}

**Requirements** — {e['requirements']}

**{action}** from the repository root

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
    files = {'README.md': overview(entries), 'examples/README.md': directory(entries), 'catalog.json': encode(entries),
             'studio.json': encode(view)}
    for key, e in entries.items():
        files[e['path'] + '/README.md'] = guide(entries, key)
    # Verify repository links before writing generated guides.
    for name, content in files.items():
        if not name.endswith(".md"):
            continue
        for href in re.findall(r"\]\(([^ )]+)\)", content):
            path = href.partition("#")[0]
            if path and ":" not in path:
                target = (ROOT / name).parent / path
                if not target.exists() and os.path.relpath(target, ROOT) not in files:
                    raise ValueError(f"{name} links to missing {href}")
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
