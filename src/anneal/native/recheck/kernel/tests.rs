use super::super::{MODULES, staged};
use super::*;

// Exercise the local tool protocol without importing any proof code.
// Each binary lives outside the staging directory and has a fixed name.
const PROTOCOL: &str = r#"
use std::{env,fs,path::Path};
fn main() {
    let path=env::current_exe().unwrap();
    let bin=path.parent().unwrap();
    let mode=fs::read_to_string(bin.join("mode")).unwrap();
    let args: Vec<_> = env::args().skip(1).collect();
    for var in ["HOME", "LEAN_SYSROOT", "LD_PRELOAD"] {
        assert!(env::var_os(var).is_none());
    }
    match path.file_name().unwrap().to_str().unwrap(){
        "lean" => {
            assert!(env::var_os("PATH").is_none());
            assert_eq!(args[0..3],["-j1","-DElab.async=false","-Ddebug.skipKernelTC=false"]);
            let module = args.last().unwrap().strip_suffix(".lean").unwrap();
            let extra = if module=="Spec" {2} else {0};
            if extra>0 {
                assert_eq!(args[3..5],["-DautoImplicit=false","-DrelaxedAutoImplicit=false"]);
            }
            assert_eq!(args[3+extra..5+extra],["-DwarningAsError=true","-o"]);
            assert_eq!(fs::read_to_string(&args[6+extra]).unwrap(),module);
            fs::write(&args[5+extra],module).unwrap();
        }
        "leanexport" => {
            assert_eq!(env::var_os("PATH").as_deref(),Some(bin.as_os_str()));
            let dirs=env::var_os("LEAN_PATH").unwrap();
            assert_eq!(env::split_paths(&dirs).next().unwrap(),env::current_dir().unwrap());
            assert_eq!(args,["Expected","Proof","--","Expected.claim","Proof.verify"]);
            assert!(Path::new("Check.olean").is_file());
            if mode=="source" {fs::write("Proof.olean","changed").unwrap();}
            if mode=="hang" {std::thread::sleep(std::time::Duration::from_secs(3));}
            if mode=="empty" {return;}
            if mode=="error" {std::process::exit(1);}
            println!("stream");
        }
        "con-ron" => {
            fs::write(bin.join("invoked"),b"yes").unwrap();
            assert!(env::var_os("PATH").is_none() && env::var_os("LEAN_PATH").is_none());
            assert_eq!(args,["--verified","--jobs=1","proof_full.ndjson"]);
            assert_eq!(fs::read_to_string(&args[2]).unwrap(),"stream\n");
            match mode.as_str() {
                "zero"=>println!("con-ron: accepted 0 declarations (--verified)"),
                "trust"=>println!("con-ron: accepted 42 declarations (--trusted)"),
                "silent"=>(),
                "extra"=>println!("ignored\ncon-ron: accepted 42 declarations (--verified)"),
                _=>println!("con-ron: accepted 42 declarations (--verified)")
            }
            if mode=="changed" {fs::write(&args[2],"different").unwrap();}
            if mode=="failure" {std::process::exit(1);}
        }
        _=>panic!()
    }
}
"#;

#[test]
fn kernel_requires_a_complete_pinned_export_and_verified_acceptance() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().canonicalize().unwrap().join("trusted tools");
    fs::create_dir(&bin).unwrap();
    let tools = LeanToolchain {
        lean: bin.join("lean"),
        mir_wp: bin.clone(),
        trusted: bin.clone(),
    };
    fs::write(bin.join("protocol.rs"), PROTOCOL).unwrap();
    assert!(
        Command::new("rustc")
            .env("RUSTUP_TOOLCHAIN", "stable")
            .current_dir(&bin)
            .args([
                "--edition=2024",
                "--forbid=unsafe_code",
                "protocol.rs",
                "-o",
                "lean"
            ])
            .status()
            .unwrap()
            .success()
    );
    let pin = digest("stream\n");
    let run = |mode: &str, hash: &str| {
        fs::write(bin.join("mode"), mode).unwrap();
        let budget = if mode == "hang" {
            Duration::from_millis(250)
        } else {
            Duration::from_secs(5)
        };
        staged(&tools, MODULES.map(str::as_bytes), budget, Some(hash))
    };
    assert!(run("absent", &pin).is_err());
    fs::copy(&tools.lean, bin.join("leanexport")).unwrap();
    assert!(run("absent", &pin).is_err());
    fs::copy(&tools.lean, bin.join("con-ron")).unwrap();
    for mode in ["empty", "error", "source", "hang"] {
        let err = run(mode, &pin).unwrap_err();
        if mode == "hang" {
            assert!(err.message.contains("timed out"), "{err}");
        }
    }
    let mismatch = run("mismatch", &digest("other")).unwrap_err();
    assert!(mismatch.message.contains("pinned Anneal audit"));
    assert!(!bin.join("invoked").exists());
    run("success", &pin).unwrap();
    assert!(bin.join("invoked").exists());
    for mode in ["failure", "changed", "zero", "trust", "silent", "extra"] {
        assert!(run(mode, &pin).is_err(), "{mode}");
    }
}
