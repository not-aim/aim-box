//! Bounded, read-only keyboard HUD substitutions for the prompt movie.
//! Inspired by the DirectStorage hook in PR #937 (812e721d), originally
//! Marvisak/VIctory PR #3399 by anoyarou (GPL-3.0-or-later).
//! No general patch-list interpreter or downloaded assets are accepted.

mod swf;
mod zlib_exact;
mod prompts;

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::sync::atomic::{AtomicBool, Ordering};

const MAX: usize = 1 << 20;
const MAX_PATCHES: usize = 8;

pub(crate) struct Patch {
    offset: u64,
    original: Box<[u8]>,
    replacement: Box<[u8]>,
    used: AtomicBool,
}

/// A generated candidate. Original bytes and ranges are private; callers
/// cannot use this API as a general arbitrary-file patch facility.
pub struct Prepared {
    archive_len: u64,
    patches: Arc<[Patch]>,
    pub locations: Vec<(u64, usize)>,
    pub labels: Vec<(String, String)>,
    pub preview: String,
}

struct Registered { archive_len: u64, patches: Arc<[Patch]> }
static ACTIVE: OnceLock<Registered> = OnceLock::new();

impl Prepared {
    /// Before the title starts. A second call cannot change an active set.
    pub fn install(self) -> Result<(), String> {
        ACTIVE.set(Registered {archive_len:self.archive_len,patches:self.patches})
            .map_err(|_| "keyboard HUD is already registered".into())
    }
}

fn read_range(file: &mut std::fs::File, offset: u64, len: usize, size: u64) -> Option<Vec<u8>> {
    if len == 0 || len > MAX || offset.checked_add(len as u64)? > size { return None; }
    let mut bytes=vec![0;len];
    file.seek(SeekFrom::Start(offset)).ok()?;
    file.read_exact(&mut bytes).ok()?;
    Some(bytes)
}

fn read_movie(file: &mut std::fs::File, at: u64, stored: usize, size: u64) -> Option<(u64, Vec<u8>, Vec<u8>)> {
    let original=read_range(file,at,stored,size)?;
    let movie=zlib_exact::inflate(&original,MAX)?;
    if movie.stream_len!=stored || prompts::names(&movie.data).is_none() {return None;}
    Some((at,original,movie.data))
}

fn scan(file: &mut std::fs::File, size: u64) -> Result<Vec<(u64, Vec<u8>, Vec<u8>)>,String> {
    const CHUNK:usize=32<<20;
    let mut buf=vec![0;CHUNK+512];
    let mut found=Vec::new();
    let mut base=0u64;
    while base<size {
        let n=(size-base).min(buf.len() as u64) as usize;
        file.seek(SeekFrom::Start(base)).map_err(|e|e.to_string())?;
        file.read_exact(&mut buf[..n]).map_err(|e|e.to_string())?;
        for at in (0..n.min(CHUNK)).step_by(16) {
            if buf[at]!=0x78 {continue;}
            let Some(head)=zlib_exact::inflate_prefix(&buf[at..(at+512).min(n)],16) else {continue;};
            if !swf::is_movie(&head) || !matches!(swf::declared_len(&head),Some(16..=MAX)) {continue;}
            let offset=base+at as u64;
            let len=(size-offset).min(MAX as u64) as usize;
            let original=read_range(file,offset,len,size).ok_or("could not read a movie candidate")?;
            if let Some(movie)=zlib_exact::inflate(&original,MAX) {
                if prompts::names(&movie.data).is_some() {
                    if found.len()==MAX_PATCHES {return Err("too many prompt movies".into());}
                    found.push((offset,original[..movie.stream_len].to_vec(),movie.data));
                }
            }
        }
        base+=CHUNK as u64;
    }
    Ok(found)
}

/// Reads this copy's prompt movie, checks cached locations if given, and
/// builds only its glyph shapes. Does not write or run any game content.
pub fn prepare(archive:&Path, bindings:&str, known:&[(u64,usize)]) -> Result<Prepared,String> {
    if bindings.len()>64<<10 {return Err("bindings file is too large".into());}
    if !archive.file_name().and_then(|n|n.to_str()).is_some_and(|n|n.eq_ignore_ascii_case("data.rpf")) {
        return Err("keyboard HUD requires the game's data.rpf".into());
    }
    let keys=crate::modules::gameinput::mnk::prompt_keys(bindings)?;
    let mut file=std::fs::File::open(archive).map_err(|e|e.to_string())?;
    let size=file.metadata().map_err(|e|e.to_string())?.len();
    let cached=(!known.is_empty() && known.len()<=MAX_PATCHES)
        .then(||known.iter().map(|&(at,len)|read_movie(&mut file,at,len,size)).collect::<Option<Vec<_>>>()).flatten();
    let mut movies=match cached {Some(m)=>m,None=>scan(&mut file,size)?};
    movies.sort_by_key(|m|m.0);
    if movies.is_empty() {return Err("no supported prompt-icon movie found".into());}
    let mut patches=Vec::new();
    let mut locations=Vec::new();
    let (mut labels,mut preview)=(Vec::new(),String::new());
    let mut previous_end=0;
    for (offset,original,movie) in movies {
        let end=offset.checked_add(original.len() as u64).ok_or("range overflow")?;
        if offset<previous_end || end>size {return Err("overlapping or invalid movie ranges".into());}
        previous_end=end;
        let rebuilt=prompts::rebuild(&movie,&keys)?;
        let replacement=zlib_exact::exact(&rebuilt.movie,original.len(),zlib_exact::fast)
            .ok_or_else(||format!("new glyphs do not fit the original compressed entry (level-9 size {}, target {})",zlib_exact::fast(&rebuilt.movie).len()+6,original.len()))?;
        // Verify with the existing independent inflater before registering.
        let mut checked=vec![0;rebuilt.movie.len()];
        let (checked,rc)=zlib_rs::decompress_slice(&mut checked,&replacement,zlib_rs::InflateConfig::default());
        if rc!=zlib_rs::ReturnCode::Ok || checked!=rebuilt.movie {return Err("rebuilt stream verification failed".into());}
        locations.push((offset,original.len()));
        labels=rebuilt.labels;
        preview=rebuilt.preview;
        patches.push(Patch {offset,original:original.into(),replacement:replacement.into(),used:AtomicBool::new(false)});
    }
    Ok(Prepared {archive_len:size,patches:patches.into(),locations,labels,preview})
}

/// Only data.rpf of the same length, with the exact original bytes in
/// every affected range. Every other file and any mismatch remains stock.
pub(crate) fn for_file(name:&str,file:&std::fs::File) -> Option<Arc<[Patch]>> {
    let active=ACTIVE.get()?;
    matching(name,file,active.archive_len,&active.patches)
}

fn matching(name:&str,file:&std::fs::File,size:u64,patches:&Arc<[Patch]>) -> Option<Arc<[Patch]>> {
    use std::os::windows::fs::FileExt;
    if !name.rsplit(['\\','/']).next().is_some_and(|n|n.eq_ignore_ascii_case("data.rpf"))
        || file.metadata().ok().is_none_or(|m|m.len()!=size) {return None;}
    for patch in patches.iter() {
        let mut bytes=vec![0;patch.original.len()];
        let mut done=0;
        while done<bytes.len() {
            match file.seek_read(&mut bytes[done..],patch.offset+done as u64) {
                Ok(0)|Err(_)=>return None,
                Ok(n)=>done+=n,
            }
        }
        if bytes.as_slice()!=patch.original.as_ref() {
            tracing::warn!("keyboard HUD: original bytes differ; keeping the stock prompts");
            return None;
        }
    }
    tracing::info!(ranges=patches.len(),"keyboard HUD: verified prompt ranges registered for data.rpf");
    Some(Arc::clone(patches))
}

#[cfg(test)]
pub(crate) fn test_patch(offset:u64,original:&[u8],replacement:&[u8]) -> Arc<[Patch]> {
    assert_eq!(original.len(),replacement.len());
    vec![Patch {offset,original:original.into(),replacement:replacement.into(),used:AtomicBool::new(false)}].into()
}

pub(crate) fn apply(patches:&[Patch],out:&mut[u8],offset:u64) {
    let Some(end)=offset.checked_add(out.len() as u64) else {return;};
    for patch in patches {
        let Some(patch_end)=patch.offset.checked_add(patch.replacement.len() as u64) else {continue;};
        let (from,to)=(patch.offset.max(offset),patch_end.min(end));
        if from>=to {continue;}
        out[(from-offset) as usize..(to-offset) as usize]
            .copy_from_slice(&patch.replacement[(from-patch.offset) as usize..(to-patch.offset) as usize]);
        if !patch.used.swap(true,Ordering::Relaxed) {
            tracing::info!(offset=patch.offset,"keyboard HUD: first prompt read served with keyboard glyphs");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_exact_original_ranges_are_overlaid_and_partial_reads_work() {
        let dir=tempfile::tempdir().unwrap();
        let path=dir.path().join("data.rpf");
        std::fs::write(&path,b"0123456789abcdef").unwrap();
        let file=std::fs::File::open(&path).unwrap();
        let patches:Arc<[Patch]>=vec![Patch {offset:4,original:Box::from(*b"4567"),replacement:Box::from(*b"KEYS"),used:AtomicBool::new(false)}].into();
        assert_eq!(matching("G:\\DATA.RPF",&file,16,&patches).unwrap().len(),1);
        assert!(matching("G:\\other.rpf",&file,16,&patches).is_none());
        assert!(matching("data.rpf",&file,15,&patches).is_none());
        let mut whole=*b"0123456789abcdef";
        apply(&patches,&mut whole,0);
        assert_eq!(&whole,b"0123KEYS89abcdef");
        for (at,len) in [(0,2),(3,2),(4,4),(6,4),(8,2)] {
            let mut read=b"0123456789abcdef"[at..at+len].to_vec();
            apply(&patches,&mut read,at as u64);
            assert_eq!(read,whole[at..at+len]);
        }
        let mut unchanged=[1;8];
        apply(&patches,&mut unchanged,u64::MAX-3);
        assert_eq!(unchanged,[1;8]);
        let changed=vec![Patch {offset:4,original:Box::from(*b"nope"),replacement:Box::from(*b"KEYS"),used:AtomicBool::new(false)}].into();
        assert!(matching("data.rpf",&file,16,&changed).is_none());
        assert_eq!(std::fs::read(&path).unwrap(),b"0123456789abcdef");
    }
    #[test]
    fn malformed_movies_and_oversized_bindings_are_refused() {
        assert!(swf::tags(&[0xff,0xff,0xff,0xff],0,2).is_none());
        assert!(swf::tags(&[0,0],3,2).is_none());
        assert!(prepare(Path::new("data.rpf"),&"A".repeat((64<<10)+1),&[]).is_err());
        assert!(prepare(Path::new("other.rpf"),"A=Enter",&[]).is_err());
    }
}
