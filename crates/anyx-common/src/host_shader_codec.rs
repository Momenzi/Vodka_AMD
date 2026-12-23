//! Binary codec for `larp_shader::emit::HostShader` binding metadata (excluding
//! the `dxil` bytes, which are stored separately in `.dxilpack`), allowing
//! `ANYX_AOT_DIR` hits in `anyx-vodka.exe` to reconstruct a complete
//! `HostShader` without invoking `larp_shader::emit::translate()`.

use larp_shader::emit::{HostShader, StaticSampler, UserData};
use larp_shader::resource::RootIndexedView;
use larp_shader::{HwStage, RootType};

const MAGIC: &[u8; 8] = b"ANYXHS01";

const STAGES: [HwStage; 8] = [
    HwStage::Ps,
    HwStage::Vs,
    HwStage::Gs,
    HwStage::Es,
    HwStage::Hs,
    HwStage::Ls,
    HwStage::Cs,
    HwStage::Ms,
];

fn root_to_u32(r: RootType) -> u32 {
    match r {
        RootType::Constants => 0,
        RootType::Descriptor => 1,
        RootType::Table => 2,
        RootType::ImmediateSampler => 3,
        RootType::ResourceHeap => 4,
        RootType::SamplerHeap => 5,
        RootType::Other(x) => 6 + x,
    }
}

fn u32_to_root(v: u32) -> Option<RootType> {
    Some(match v {
        0 => RootType::Constants,
        1 => RootType::Descriptor,
        2 => RootType::Table,
        3 => RootType::ImmediateSampler,
        4 => RootType::ResourceHeap,
        5 => RootType::SamplerHeap,
        other => RootType::Other(other - 6),
    })
}

/// Encodes all binding fields of `HostShader` (everything except `dxil`).
pub fn encode_bindings(s: &HostShader) -> Vec<u8> {
    let mut out = Vec::with_capacity(256);
    out.extend_from_slice(MAGIC);
    let word = |out: &mut Vec<u8>, v: u32| out.extend_from_slice(&v.to_le_bytes());

    let stage = STAGES.iter().position(|&x| x == s.stage).unwrap_or(0) as u32;
    word(&mut out, stage);

    word(&mut out, s.user_data.len() as u32);
    for u in &s.user_data {
        for v in [u.index, u32::from(u.slot), root_to_u32(u.root), u.dword] {
            word(&mut out, v);
        }
    }

    word(&mut out, s.samplers.len() as u32);
    for sampler in &s.samplers {
        for &v in sampler {
            word(&mut out, v);
        }
    }

    word(&mut out, s.static_samplers.len() as u32);
    for t in &s.static_samplers {
        let [u, v, w] = t.address;
        for val in [
            t.filter,
            u,
            v,
            w,
            t.mip_lod_bias.to_bits(),
            t.max_anisotropy,
            t.comparison,
            t.border,
            t.min_lod.to_bits(),
            t.max_lod.to_bits(),
        ] {
            word(&mut out, val);
        }
    }

    for slots in [&s.root_cbvs, &s.root_srvs, &s.root_uavs] {
        word(&mut out, slots.len() as u32);
        out.extend_from_slice(slots);
    }

    word(&mut out, s.root_indexed_views.len() as u32);
    for view in &s.root_indexed_views {
        for val in [
            u32::from(view.table_slot),
            u32::from(view.constant_slot),
            view.constant_dword,
            view.byte_offset,
            u32::from(view.shift),
        ] {
            word(&mut out, val);
        }
    }

    word(&mut out, s.half_views.len() as u32);
    for &(slot, dword) in &s.half_views {
        word(&mut out, u32::from(slot));
        word(&mut out, dword);
    }
    word(&mut out, s.half_accesses);
    for n in s.lds_meetings {
        word(&mut out, n);
    }

    word(&mut out, s.constant_reads.len() as u32);
    for &(slot, dword, end, computed) in &s.constant_reads {
        for val in [u32::from(slot), dword, end, computed] {
            word(&mut out, val);
        }
    }

    word(&mut out, s.slot_views.len() as u32);
    for &(slot, entry) in &s.slot_views {
        word(&mut out, u32::from(slot));
        word(&mut out, entry);
    }

    word(&mut out, s.promoted_cbvs.len() as u32);
    for &(b_reg, slot, entry) in &s.promoted_cbvs {
        word(&mut out, u32::from(b_reg));
        word(&mut out, u32::from(slot));
        word(&mut out, entry);
    }

    word(&mut out, s.promoted_srvs.len() as u32);
    for &(t_reg, slot, entry, max_bytes) in &s.promoted_srvs {
        word(&mut out, u32::from(t_reg));
        word(&mut out, u32::from(slot));
        word(&mut out, entry);
        word(&mut out, max_bytes);
    }

    word(&mut out, s.promoted_table_srvs.len() as u32);
    for &(t_reg, slot, entry, shape) in &s.promoted_table_srvs {
        word(&mut out, u32::from(t_reg));
        word(&mut out, u32::from(slot));
        word(&mut out, entry);
        word(&mut out, u32::from(shape));
    }

    word(&mut out, u32::from(s.promoted_bundle));

    word(&mut out, s.promoted_samplers.len() as u32);
    for &(s_reg, slot, first, count) in &s.promoted_samplers {
        word(&mut out, u32::from(s_reg));
        word(&mut out, u32::from(slot));
        word(&mut out, first);
        word(&mut out, u32::from(count));
    }

    word(&mut out, s.promoted_table_uavs.len() as u32);
    for &(u_reg, slot, entry, shape) in &s.promoted_table_uavs {
        word(&mut out, u32::from(u_reg));
        word(&mut out, u32::from(slot));
        word(&mut out, entry);
        word(&mut out, u32::from(shape));
    }

    word(&mut out, u32::from(s.packed_shifts));
    word(&mut out, u32::from(s.raw_uav_shift_base));
    out
}

/// Decodes binding metadata and reattaches `dxil` to produce a complete `HostShader`.
pub fn decode_bindings(bytes: &[u8], dxil: Vec<u8>) -> Option<HostShader> {
    struct Reader<'a>(&'a [u8]);
    impl<'a> Reader<'a> {
        fn take(&mut self, n: usize) -> Option<&'a [u8]> {
            let (head, rest) = self.0.split_at_checked(n)?;
            self.0 = rest;
            Some(head)
        }
        fn word(&mut self) -> Option<u32> {
            Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
        }
        fn byte_vec(&mut self) -> Option<Vec<u8>> {
            let n = self.word()? as usize;
            Some(self.take(n)?.to_vec())
        }
        fn u8_word(&mut self) -> Option<u8> {
            u8::try_from(self.word()?).ok()
        }
    }

    let payload = bytes.strip_prefix(MAGIC)?;
    let mut r = Reader(payload);

    let stage = *STAGES.get(r.word()? as usize)?;

    let user_len = r.word()? as usize;
    let mut user_data = Vec::with_capacity(user_len.min(1024));
    for _ in 0..user_len {
        user_data.push(UserData {
            index: r.word()?,
            slot: r.u8_word()?,
            root: u32_to_root(r.word()?)?,
            dword: r.word()?,
        });
    }

    let samplers_len = r.word()? as usize;
    let mut samplers = Vec::with_capacity(samplers_len.min(256));
    for _ in 0..samplers_len {
        samplers.push([r.word()?, r.word()?, r.word()?, r.word()?]);
    }

    let static_len = r.word()? as usize;
    let mut static_samplers = Vec::with_capacity(static_len.min(256));
    for _ in 0..static_len {
        static_samplers.push(StaticSampler {
            filter: r.word()?,
            address: [r.word()?, r.word()?, r.word()?],
            mip_lod_bias: f32::from_bits(r.word()?),
            max_anisotropy: r.word()?,
            comparison: r.word()?,
            border: r.word()?,
            min_lod: f32::from_bits(r.word()?),
            max_lod: f32::from_bits(r.word()?),
        });
    }

    let root_cbvs = r.byte_vec()?;
    let root_srvs = r.byte_vec()?;
    let root_uavs = r.byte_vec()?;

    let riv_len = r.word()? as usize;
    let mut root_indexed_views = Vec::with_capacity(riv_len.min(256));
    for _ in 0..riv_len {
        root_indexed_views.push(RootIndexedView {
            table_slot: r.u8_word()?,
            constant_slot: r.u8_word()?,
            constant_dword: r.word()?,
            byte_offset: r.word()?,
            shift: r.u8_word()?,
        });
    }

    let hv_len = r.word()? as usize;
    let mut half_views = Vec::with_capacity(hv_len.min(256));
    for _ in 0..hv_len {
        half_views.push((r.u8_word()?, r.word()?));
    }
    let half_accesses = r.word()?;
    let lds_meetings = [r.word()?, r.word()?];

    let cr_len = r.word()? as usize;
    let mut constant_reads = Vec::with_capacity(cr_len.min(512));
    for _ in 0..cr_len {
        constant_reads.push((r.u8_word()?, r.word()?, r.word()?, r.word()?));
    }

    let sv_len = r.word()? as usize;
    let mut slot_views = Vec::with_capacity(sv_len.min(512));
    for _ in 0..sv_len {
        slot_views.push((r.u8_word()?, r.word()?));
    }

    let pcbv_len = r.word()? as usize;
    let mut promoted_cbvs = Vec::with_capacity(pcbv_len.min(64));
    for _ in 0..pcbv_len {
        promoted_cbvs.push((r.u8_word()?, r.u8_word()?, r.word()?));
    }

    let psrv_len = r.word()? as usize;
    let mut promoted_srvs = Vec::with_capacity(psrv_len.min(64));
    for _ in 0..psrv_len {
        promoted_srvs.push((r.u8_word()?, r.u8_word()?, r.word()?, r.word()?));
    }

    let ptsrv_len = r.word()? as usize;
    let mut promoted_table_srvs = Vec::with_capacity(ptsrv_len.min(128));
    for _ in 0..ptsrv_len {
        promoted_table_srvs.push((r.u8_word()?, r.u8_word()?, r.word()?, r.u8_word()?));
    }

    let promoted_bundle = r.u8_word()?;

    let psamp_len = r.word()? as usize;
    let mut promoted_samplers = Vec::with_capacity(psamp_len.min(64));
    for _ in 0..psamp_len {
        promoted_samplers.push((r.u8_word()?, r.u8_word()?, r.word()?, r.u8_word()?));
    }

    let ptuav_len = r.word()? as usize;
    let mut promoted_table_uavs = Vec::with_capacity(ptuav_len.min(64));
    for _ in 0..ptuav_len {
        promoted_table_uavs.push((r.u8_word()?, r.u8_word()?, r.word()?, r.u8_word()?));
    }

    let packed_shifts = r.word()? != 0;
    let raw_uav_shift_base = r.u8_word()?;
    if !r.0.is_empty() {
        return None;
    }

    Some(HostShader {
        stage,
        dxil,
        user_data,
        samplers,
        static_samplers,
        root_cbvs,
        root_srvs,
        root_uavs,
        root_indexed_views,
        half_views,
        half_accesses,
        lds_meetings,
        constant_reads,
        slot_views,
        promoted_cbvs,
        promoted_srvs,
        promoted_table_srvs,
        promoted_bundle,
        promoted_samplers,
        promoted_table_uavs,
        raw_uav_shift_base,
        packed_shifts,
    })
}
