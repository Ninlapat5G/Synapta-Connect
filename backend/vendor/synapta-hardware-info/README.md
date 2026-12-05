# synapta-hardware-info

Rust API for the hardware fields shared by Synapta applications.
`usage()` measures CPU and memory. `inventory(deadline)` returns processor,
RAM module, physical disk, GPU and driver information from the local operating
system. Inventory callers share one native probe and a 60-second cache.

Run the sample from the Core workspace.

```text
cargo run --locked -p synapta-hardware-info --example summary
```

The optional fields describe what the operating system exposes. Windows uses
CIM for hardware and signed driver metadata, and DXGI for GPU memory. Linux
uses procfs and sysfs, including DRM and platform devices. Linux systems without
EDAC typically provide total RAM without DIMM records. Disk mounts are separate
from physical disk inventory. The API omits serial numbers.
