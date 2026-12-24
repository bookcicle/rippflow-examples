# Rippflow examples

For cloud examples, use a portable WASI 0.2 component with the Rippflow handler ABI. Declare `runtime: wasm`, bind every cloud phase to a WASM artifact and use a supported WASM group. Keep native command handlers in local manifests only.

A hosted runner, a cloud environment flag or a successful native fixture alone does not demonstrate WASM compatibility. Build the component, validate the cloud workflow with `rippflow wasm validate-deployment` against the actual artifact, and execute it under Wasmtime. Fail closed if the artifact is missing or rejected. Exercise both modes separately before claiming parity.

Document which work the guest performs and which capabilities require an external worker. Distinguish local simulation, hosted tests and a deployed Rippflow installation in reports. See [the software quality example](examples/software-quality/cloud/README.md).
