//! Resolve only ELF addresses observed while stepping, against the same immutable
//! sandbox image that was executed. No debug links or other files are read.
use super::DebugSource;
use gimli::{Dwarf, EndianSlice, LittleEndian};
use object::{
    Object, ObjectKind, ObjectSection, ObjectSegment, SegmentFlags, elf, read::elf::ElfFile64,
};

// Leave budget for the worker, executable image and addr2line's indices.
// The sandbox also caps process memory and the entire session wall time.
const MAX_DWARF: usize = 8 * 1024 * 1024;

pub(super) struct SourceMap<'image> {
    elf: ElfFile64<'image, object::LittleEndian>,
    context: addr2line::Context<EndianSlice<'image, LittleEndian>>,
    load_bias: u64,
}

impl<'image> SourceMap<'image> {
    pub(super) fn new(image: &'image [u8], entry_pc: u64) -> Option<Self> {
        let elf = ElfFile64::<object::LittleEndian>::parse(image).ok()?;
        if elf.section_by_name(".debug_line")?.size() == 0 {
            return None;
        }
        let load_bias = match elf.kind() {
            ObjectKind::Executable if elf.entry() == entry_pc => 0,
            ObjectKind::Dynamic => entry_pc.checked_sub(elf.entry())?,
            _ => return None,
        };
        let mut budget = MAX_DWARF;
        let dwarf = Dwarf::load(|id| {
            let data = match elf.section_by_name(id.name()) {
                Some(section) => {
                    if matches!(section.flags(), object::SectionFlags::Elf { sh_flags, .. }
                        if sh_flags.contains(elf::SHF_COMPRESSED))
                    {
                        return Err(());
                    }
                    let data = section.data().map_err(|_| ())?;
                    budget = budget.checked_sub(data.len()).ok_or(())?;
                    data
                }
                None => &[],
            };
            Ok(EndianSlice::new(data, LittleEndian))
        })
        .ok()?;
        let context = addr2line::Context::from_dwarf(dwarf).ok()?;
        Some(Self {
            elf,
            context,
            load_bias,
        })
    }

    pub(super) fn location(&self, pc: u64) -> Option<DebugSource> {
        let address = pc.checked_sub(self.load_bias)?;
        if !self.elf.segments().any(|segment| {
            matches!(segment.flags(), SegmentFlags::Elf { p_flags, .. } if p_flags.contains(elf::PF_X))
                && address.checked_sub(segment.address()).is_some_and(|offset| offset < segment.size())
        }) {
            return None;
        }
        let location = self.context.find_location(address).ok()??;
        DebugSource::from_parts(location.file?, location.line?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_actual_rust_line_tables_and_rejects_non_code_addresses() {
        let dir = tempfile::tempdir().unwrap();
        let fixture = dir.path().join("fixture");
        let source = "src/worker/native_debug_source_fixture.rs";
        let output = std::process::Command::new("rustc")
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .args([
                "--edition=2024",
                "-Cdebuginfo=1",
                "-Cpanic=abort",
                "-Crelocation-model=static",
                "-Clink-arg=-nostdlib",
                "-Clink-arg=-static",
                "-Clink-arg=-no-pie",
                source,
                "-o",
            ])
            .arg(&fixture)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let image = std::fs::read(fixture).unwrap();
        let elf = ElfFile64::<object::LittleEndian>::parse(image.as_slice()).unwrap();
        let map = SourceMap::new(&image, elf.entry()).unwrap();
        let entry = map.location(elf.entry()).unwrap();
        assert!(entry.path.ends_with(source), "{entry:?}");
        assert_eq!(entry.line, 12);
        assert_eq!(map.location(elf.entry() + 1).unwrap(), entry);
        assert_eq!(map.location(elf.entry() + 9).unwrap().line, 15);
        assert!(map.location(0).is_none());
        assert!(SourceMap::new(&image, elf.entry() + 1).is_none());
        assert!(SourceMap::new(&image[..image.len() / 2], elf.entry()).is_none());
    }
}
