# Smooth lamp shadows

`b1eb5db361c10621.compute.hlsl` is the filter that **Smooth lamp shadows** uses for ray-traced lamp shadows. With the setting off, the file of the same name in `shaders/replace` runs instead.

The compiled `.dxil` is kept here and built into the program, so the shader folder of a release stays as it is. After a change, compile it again from the root of the repository and update the two pins in the tests of `crates/larp-gpu/src/shader_replace.rs`:

```powershell
dxc -nologo -T cs_6_6 -E main -HV 2021 -O3 -Qstrip_reflect shaders/smooth/b1eb5db361c10621.compute.hlsl -Fo shaders/smooth/b1eb5db361c10621.compute.dxil
```
