# Software quality WASM controller

Build from this directory with Node 24 and the Rippflow CLI.

```sh
npm ci
npm run build
rippflow wasm validate-deployment workflow.json --handlers handlers.json --wasm dist/handler.wasm --json
rippflow run workflow.json --handlers handlers.json --input input.json --json
```

The sample starts a run. The completed handler returns `{"action":"inspect_repo"}`. The [host adapter](../wasm_host.py) sends the next evidence snapshot to the same component after each action. Evidence includes a status, exit codes, revision, change counts and a discovery flag. The guest has no network access, repository contents or credentials.

The guest gates issue filing on three failures after a clean baseline. It checks revision and diff limits and the sequence of test outcomes before allowing review. Approval permits handoff to a human. The host checks assertion text, verifies the frozen test and implements the allowed operations. A Git and Docker worker must remain available for the entire job.

Run `MODE=cloud python -m unittest -v` from the parent directory for integration coverage. This exercises the built artifact on the current host. A deployment validation report does not provision a remote installation.
