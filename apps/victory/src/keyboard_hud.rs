//! Native keyboard prompt preparation. Reads the game archive and the
//! existing binding profile; writes only a location cache and SVG preview.
use std::path::{Path,PathBuf};
use std::io::Read as _;
use anyhow::{Context,Result,bail};

fn read_limited(path:&Path,limit:usize) -> Result<String> {
    let mut text=String::new();
    std::fs::File::open(path)?.take((limit+1) as u64).read_to_string(&mut text)?;
    if text.len()>limit {bail!("file exceeds the keyboard HUD size limit");}
    Ok(text)
}

fn bindings(path:Option<PathBuf>) -> Result<String> {
    let path=match path.or_else(||std::env::var_os("VICTORY_MNK_BINDINGS").map(PathBuf::from)) {
        Some(path)=>path,
        None=>bail!("VICTORY_MNK_BINDINGS is required for matching HUD labels"),
    };
    read_limited(&path,64<<10).with_context(||format!("reading {}",path.display()))
}

fn fingerprint(archive:&Path) -> Result<String> {
    let m=std::fs::metadata(archive)?;
    let changed=m.modified()?.duration_since(std::time::UNIX_EPOCH)?.as_nanos();
    Ok(format!("keyboard-hud-v1 {} {changed}",m.len()))
}

fn locations(text:&str,stamp:&str) -> Vec<(u64,usize)> {
    let mut lines=text.lines();
    if lines.next()!=Some(stamp) {return Vec::new();}
    let mut out=Vec::new();
    for line in lines {
        let Some((offset,len))=line.split_once(' ') else {return Vec::new();};
        let (Ok(offset),Ok(len))=(offset.parse::<u64>(),len.parse::<usize>()) else {return Vec::new();};
        if out.len()==8 || len==0 || len>1<<20 || offset.checked_add(len as u64).is_none() {return Vec::new();}
        out.push((offset,len));
    }
    out
}

fn prepare(game:&Path,out:&Path,profile:Option<PathBuf>) -> Result<victory_hle::keyboard_hud::Prepared> {
    victory_core::ensure_outside_repo(out)?;
    let archive=game.join("data.rpf");
    let stamp=fingerprint(&archive)?;
    let index=out.join("locations.txt");
    let known=read_limited(&index,4096).ok().map(|s|locations(&s,&stamp)).unwrap_or_default();
    let profile=bindings(profile)?;
    let start=std::time::Instant::now();
    let prepared=victory_hle::keyboard_hud::prepare(&archive,&profile,&known).map_err(anyhow::Error::msg)?;
    let mut index_text=stamp;
    index_text.push('\n');
    for (offset,len) in &prepared.locations {index_text.push_str(&format!("{offset} {len}\n"));}
    // A bad/incomplete cache is ignored on the next start; it never
    // supplies replacement bytes. Those are rebuilt from the archive.
    if let Err(error)=std::fs::create_dir_all(out).and_then(|_|std::fs::write(&index,index_text)) {
        eprintln!("keyboard HUD: could not save the location cache ({error})");
    }
    for (action,label) in &prepared.labels {println!("keyboard HUD   {action}: {label}");}
    println!("keyboard HUD   {} prompt movie(s) built in {:.2}s; restart after rebinding",prepared.locations.len(),start.elapsed().as_secs_f64());
    Ok(prepared)
}

pub(crate) fn install(cfg:&victory_core::Config,game:&Path) {
    let prepared=cfg.cache_subdir("keyboard-hud").and_then(|out|prepare(game,&out,None));
    match prepared.and_then(|p|p.install().map_err(anyhow::Error::msg)) {
        Ok(())=>{},
        Err(error)=>eprintln!("keyboard HUD: {error:#}; keeping the original controller prompts"),
    }
}

/// Builds/verifies a preview without running the game.
pub(crate) fn run(game:Option<PathBuf>,out:Option<PathBuf>,profile:Option<PathBuf>) -> Result<()> {
    let cfg=victory_core::Config::load()?;
    let game=match game {Some(game)=>game,None=>cfg.require_game_dir()?.to_path_buf()};
    let out=match out {Some(out)=>out,None=>cfg.cache_subdir("keyboard-hud")?};
    let prepared=prepare(&game,&out,profile)?;
    let path=out.join("keyboard-hud-preview.svg");
    std::fs::write(&path,&prepared.preview)?;
    println!("preview        {} (generated glyph preview, not an in-game capture)",path.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cached_locations_are_bounded_and_tied_to_the_archive_stamp() {
        assert_eq!(locations("stamp\n123 9644\n","stamp"),vec![(123,9644)]);
        assert!(locations("old\n123 9644\n","stamp").is_empty());
        assert!(locations("stamp\n18446744073709551615 10\n","stamp").is_empty());
        assert!(locations("stamp\n10 1048577\n","stamp").is_empty());
        assert!(locations(&format!("stamp\n{}","10 10\n".repeat(9)),"stamp").is_empty());
    }
}
