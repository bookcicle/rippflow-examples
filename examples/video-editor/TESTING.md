# Local verification

Follow the [Fedora setup](README.md#fedora-setup) first. Use a fresh clone and a cached base.en model. Install ImageMagick 7 with SVG support and lsof for the full suite. The watcher service can stay disabled.

```sh
sh fixtures.sh
rippflow validate --project rippflow.yaml --json
rippflow run --project rippflow.yaml --input input.json --timeout-seconds 120 --json >fixture.log
.env13/bin/python verify.py fixture fixture.log
.env13/bin/python -m unittest discover
git check-ignore fixture.log debug.log.1 logs/events.json runs/fixture/output/manifest.json
git ls-files -ci --exclude-standard
```

The release check passed validation and all 38 tests. The synthetic 12-second MKV produced 16 transcribed words and 12 proposals with the rules provider. Counts can vary by model. The verifier checks the source digest, timeline, artifacts and workflow events. The final Git command should print nothing.

CI runs a subset using synthetic data. It does not certify recognition accuracy. Review every exported video, thumbnail and text file before sharing. Keep logs, screenshots and run directories private when reporting issues.
