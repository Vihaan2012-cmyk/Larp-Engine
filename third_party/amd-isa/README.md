# AMD machine-readable GPU ISA specification (RDNA 2)

`amdgpu_isa_rdna2.xml` and `amdgpu_isa_rdna1.xml` are AMD's machine-readable
ISA specifications for RDNA 2 and RDNA 1, from
https://gpuopen.com/machine-readable-isa/ (release 2026-02-20). RDNA 1 fills in
instructions the Xbox Series GPU keeps but desktop RDNA 2 dropped
(`v_mad_f32`, `v_mac_f32`, …).

Copyright (c) 2026 Advanced Micro Devices, Inc., or its affiliates.
Licensed under the MIT License, as the file's own `<License>` element states.

`crates/rdna-gen` turns it into `crates/rdna/src/table.rs`:

    cargo run -p rdna-gen -- third_party/amd-isa/amdgpu_isa_rdna2.xml third_party/amd-isa/amdgpu_isa_rdna1.xml crates/rdna/src/table.rs
