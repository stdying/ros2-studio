// Static Qt support for build.rs (task P0-03).
//
// cxx-qt links the Qt modules (and, with `link_qt_object_files`, the resource objects their
// .prl files list), but not Qt's plugins. With a static Qt (`cargo xtask prepare`) plugins
// cannot be loaded at run time, so they are linked into the binary and registered with
// Q_IMPORT_PLUGIN, like CMake's qt_import_plugins / qt_import_qml_plugins do:
//
//   * QML plugins: whatever qmlimportscanner finds for our QML files, plus the Controls
//     style chosen at run time (Fusion, see main.rs);
//   * other plugins: every plugin in PLUGIN_DIRS (platforms, GL integrations, input
//     contexts, ...) except EXCLUDED_PLUGINS. Unlike qt_import_plugins' default this
//     includes plugins Qt does not mark as default (input methods such as ibus).
//
// Plugin class names come from Qt's CMake target files. With a shared Qt this does nothing.
//
// The C++ runtime is linked statically too, like tdesktop's `-static-libstdc++
// -static-libgcc`: on Linux see `static_runtime`; with MSVC Qt uses /MT (below).
//
// Linkers: GNU ld / lld need the archives in a group (plugins reference modules listed
// before them); Apple's ld64 and MSVC's link.exe search all archives regardless of order.
// Qt writes .prl dependencies Unix-style even for MSVC (`-lws2_32`, `-L"dir"`), so they
// are translated for link.exe. A static MSVC Qt uses the static runtime (/MT): the app
// must be built with `-C target-feature=+crt-static` to match.

use std::collections::{BTreeMap, HashSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Plugin directories linked completely.
const PLUGIN_DIRS: &[&str] = &[
    "platforms",
    "xcbglintegrations",
    "wayland-shell-integration",
    "wayland-decoration-client",
    "wayland-graphics-integration-client",
    "platforminputcontexts",
    "imageformats",
    "iconengines",
];

/// Plugins in PLUGIN_DIRS that are never linked: `qdirect2d` is a second build of the
/// Windows platform plugin (same QWindows* classes), so it cannot share a binary with
/// `qwindows` (LNK2005); the app uses `qwindows`.
const EXCLUDED_PLUGINS: &[&str] = &["qdirect2d"];

/// Imports the app needs that are not written in its QML files.
const EXTRA_IMPORTS: &str = "import QtQuick.Controls.Fusion\n";

/// Controls styles the app never selects (QtQuick.Controls lists every style as an
/// optional import; only Fusion and its Basic fallback are used).
const UNUSED_STYLES: &[&str] = &["Imagine", "Material", "Universal", "FluentWinUI3", "iOS", "macOS", "Windows"];

fn unused_style(module: &str) -> bool {
    module
        .strip_prefix("QtQuick.Controls.")
        .is_some_and(|rest| UNUSED_STYLES.iter().any(|s| rest == *s || rest.starts_with(&format!("{s}."))))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Linker {
    Gnu,
    Apple,
    Msvc,
}

impl Linker {
    fn of_target() -> Linker {
        let var = |k: &str| env::var(k).unwrap_or_default();
        if var("CARGO_CFG_TARGET_ENV") == "msvc" {
            Linker::Msvc
        } else if var("CARGO_CFG_TARGET_VENDOR") == "apple" {
            Linker::Apple
        } else {
            Linker::Gnu
        }
    }

    /// File name of the static library `name` (`libfoo.a` / `foo.lib`).
    fn static_lib(self, name: &str) -> String {
        match self {
            Linker::Msvc => format!("{name}.lib"),
            _ => format!("lib{name}.a"),
        }
    }

    /// One .prl word as a linker argument; `None` drops it.
    fn link_word(self, word: &str) -> Option<String> {
        let w = word.replace('"', "");
        if self != Linker::Msvc {
            return Some(w);
        }
        if let Some(dir) = w.strip_prefix("-L") {
            return Some(format!("/LIBPATH:{dir}"));
        }
        if let Some(lib) = w.strip_prefix("-l") {
            // Unix-only libraries Qt's generic dependency lists may name.
            if ["m", "c", "dl", "pthread"].contains(&lib) {
                return None;
            }
            return Some(if lib.ends_with(".lib") { lib.to_string() } else { format!("{lib}.lib") });
        }
        if w == "-pthread" {
            return None;
        }
        Some(w)
    }
}

/// Path as a lookup key: '/' separators, and case-insensitive on Windows.
fn path_key(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    if cfg!(windows) {
        s.to_lowercase()
    } else {
        s
    }
}

fn is_object(w: &str) -> bool {
    w.ends_with(".o") || w.ends_with(".obj")
}

struct Qt {
    query: BTreeMap<String, String>,
    linker: Linker,
}

impl Qt {
    fn find() -> Option<Qt> {
        let qmake = env::var_os("QMAKE").map_or_else(|| PathBuf::from("qmake"), PathBuf::from);
        let out = Command::new(qmake).arg("-query").output().ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        let query = text.lines().filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().to_string(), v.trim().to_string())).collect();
        Some(Qt { query, linker: Linker::of_target() })
    }

    fn path(&self, key: &str) -> PathBuf {
        PathBuf::from(self.query.get(key).cloned().unwrap_or_default())
    }

    fn is_static(&self) -> bool {
        let libs = self.path("QT_INSTALL_LIBS");
        if self.linker == Linker::Msvc {
            // Qt6Core.lib exists in both cases (import library of the DLL when shared).
            return libs.join("Qt6Core.lib").is_file() && !self.path("QT_INSTALL_BINS").join("Qt6Core.dll").exists();
        }
        libs.join("libQt6Core.a").is_file()
            && !["libQt6Core.so", "libQt6Core.dylib", "QtCore.framework"].iter().any(|f| libs.join(f).exists())
    }

    /// Expands the `$$[...]` placeholders of .prl files.
    fn expand(&self, s: &str) -> String {
        let mut s = s.to_string();
        for key in ["QT_INSTALL_LIBS", "QT_INSTALL_PREFIX", "QT_INSTALL_PLUGINS", "QT_INSTALL_QML"] {
            s = s.replace(&format!("$$[{key}]"), &self.path(key).to_string_lossy());
        }
        s
    }

    /// Plugin library -> class name, from `set_target_properties(Qt6::<Class> ...
    /// IMPORTED_LOCATION_<CONFIG> "${_IMPORT_PREFIX}/<path>")` in Qt's CMake target files.
    fn plugin_classes(&self) -> BTreeMap<String, String> {
        let prefix = self.path("QT_INSTALL_PREFIX");
        let mut map = BTreeMap::new();
        let Ok(dirs) = fs::read_dir(self.path("QT_INSTALL_LIBS").join("cmake")) else { return map };
        for dir in dirs.filter_map(Result::ok) {
            let Ok(files) = fs::read_dir(dir.path()) else { continue };
            for f in files.filter_map(Result::ok) {
                let name = f.file_name().to_string_lossy().into_owned();
                if !(name.contains("Targets-") && name.ends_with(".cmake")) {
                    continue;
                }
                let Ok(text) = fs::read_to_string(f.path()) else { continue };
                let mut target = None;
                for line in text.lines() {
                    let line = line.trim();
                    if let Some(rest) = line.strip_prefix("set_target_properties(Qt6::") {
                        target = rest.split_whitespace().next().map(str::to_string);
                    } else if let (Some(t), true) = (&target, line.starts_with("IMPORTED_LOCATION_")) {
                        if let Some(loc) = line.split('"').nth(1) {
                            let loc = loc.replace("${_IMPORT_PREFIX}", &prefix.to_string_lossy());
                            map.insert(path_key(Path::new(&loc)), t.clone());
                        }
                    }
                }
            }
        }
        map
    }

    /// QMAKE_PRL_LIBS of a library (`libfoo.a` -> `libfoo.prl`) as linker arguments.
    fn prl_libs(&self, lib: &Path) -> Vec<String> {
        let prl = lib.with_extension("prl");
        let text = fs::read_to_string(&prl).unwrap_or_default();
        text.lines()
            .filter_map(|l| l.strip_prefix("QMAKE_PRL_LIBS = "))
            .flat_map(|l| l.split_whitespace().filter_map(|w| self.linker.link_word(&self.expand(w))).collect::<Vec<_>>())
            .collect()
    }
}

/// One plugin to link and import.
struct Plugin {
    lib: PathBuf,
    class: String,
}

fn qml_plugins(qt: &Qt, classes: &BTreeMap<String, String>, qml_files: &[PathBuf]) -> Vec<Plugin> {
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let extra = out_dir.join("static_qt_imports.qml");
    fs::write(&extra, format!("{EXTRA_IMPORTS}QtObject {{}}\n")).expect("write static_qt_imports.qml");

    let scanner = qt.path("QT_HOST_LIBEXECS").join("qmlimportscanner");
    let out = Command::new(&scanner)
        .arg("-qmlFiles")
        .args(qml_files)
        .arg(&extra)
        .arg("-importPath")
        .arg(qt.path("QT_INSTALL_QML"))
        .output()
        .unwrap_or_else(|e| panic!("cannot run {}: {e}", scanner.display()));
    assert!(out.status.success(), "qmlimportscanner failed: {}", String::from_utf8_lossy(&out.stderr));
    let imports: serde_json::Value = serde_json::from_slice(&out.stdout).expect("qmlimportscanner output is JSON");

    let mut plugins = Vec::new();
    for import in imports.as_array().into_iter().flatten() {
        let (Some(path), Some(plugin)) = (import["path"].as_str(), import["plugin"].as_str()) else { continue };
        if import["name"].as_str().is_some_and(unused_style) {
            continue;
        }
        let lib = Path::new(path).join(qt.linker.static_lib(plugin));
        if !lib.is_file() {
            continue;
        }
        let class = import["classname"].as_str().map(str::to_string).or_else(|| classes.get(&path_key(&lib)).cloned());
        match class {
            Some(class) => plugins.push(Plugin { lib, class }),
            None => println!("cargo::warning=no class name for QML plugin {}", lib.display()),
        }
    }
    plugins
}

/// `qdirect2d.lib` (MSVC) / `libqdirect2d.a` named in EXCLUDED_PLUGINS.
fn excluded_plugin(lib: &Path) -> bool {
    let stem = lib.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    EXCLUDED_PLUGINS.contains(&stem.strip_prefix("lib").unwrap_or(&stem))
}

fn other_plugins(qt: &Qt, classes: &BTreeMap<String, String>) -> Vec<Plugin> {
    let mut plugins = Vec::new();
    for dir in PLUGIN_DIRS {
        let Ok(entries) = fs::read_dir(qt.path("QT_INSTALL_PLUGINS").join(dir)) else { continue };
        let ext = if qt.linker == Linker::Msvc { "lib" } else { "a" };
        let mut libs: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == ext) && !excluded_plugin(p))
            .collect();
        libs.sort();
        for lib in libs {
            match classes.get(&path_key(&lib)) {
                Some(class) => plugins.push(Plugin { class: class.clone(), lib }),
                None => println!("cargo::warning=no class name for plugin {}", lib.display()),
            }
        }
    }
    plugins
}

/// GNU: links libstdc++ and libgcc statically. cxx / cxx-qt ask for the C++ library with
/// `-lstdc++` and Rust's std for libgcc with `-lgcc_s`, from several crates (and rustc
/// links with `-nodefaultlibs`), so neither `-static-libstdc++ -static-libgcc` nor cc's
/// `CXXSTDLIB_STATIC` applies to all of them. Instead a directory that answers those
/// names with static code goes first in the library search path:
///   * `libstdc++.a`: the toolchain's static libstdc++;
///   * `libgcc_s.so`: a linker script `GROUP(libgcc_eh.a libgcc.a)`, the static unwinder
///     plus libgcc's helpers (gcc-toolset's own `libgcc_s.so` is a script too, pairing
///     the system's old shared libgcc with `libgcc.a` for newer helpers).
#[cfg(unix)]
fn static_runtime(out_dir: &Path) {
    let dir = out_dir.join("static-runtime");
    fs::create_dir_all(&dir).expect("create static-runtime");
    let cxx = cc::Build::new().cpp(true).get_compiler();
    let toolchain_file = |name: &str| {
        let out = Command::new(cxx.path()).arg(format!("-print-file-name={name}")).output().expect("run the C++ compiler");
        let path = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
        assert!(path.is_absolute() && path.is_file(), "the C++ toolchain has no {name} (needed to link it statically)");
        path
    };
    let stdcxx = dir.join("libstdc++.a");
    let _ = fs::remove_file(&stdcxx);
    std::os::unix::fs::symlink(toolchain_file("libstdc++.a"), &stdcxx).expect("link libstdc++.a");
    let script = format!("GROUP ( {} {} )\n", toolchain_file("libgcc_eh.a").display(), toolchain_file("libgcc.a").display());
    fs::write(dir.join("libgcc_s.so"), script).expect("write libgcc_s.so");
    println!("cargo::rustc-link-search=native={}", dir.display());
}

#[cfg(not(unix))]
fn static_runtime(_out_dir: &Path) {}

/// Links Qt's plugins into the binary when Qt is static; does nothing otherwise.
/// `modules`: the Qt modules cxx-qt links (their resource objects are linked here too).
pub fn link_plugins(qml_files: &[PathBuf], modules: &[&str]) {
    let Some(qt) = Qt::find() else { return };
    if !qt.is_static() {
        return;
    }
    let crt_static = env::var("CARGO_CFG_TARGET_FEATURE").unwrap_or_default().split(',').any(|f| f == "crt-static");
    assert!(
        qt.linker != Linker::Msvc || crt_static,
        "this static Qt uses the static MSVC runtime (/MT): build with RUSTFLAGS=\"-C target-feature=+crt-static\""
    );
    let classes = qt.plugin_classes();
    let mut plugins = qml_plugins(&qt, &classes, qml_files);
    plugins.extend(other_plugins(&qt, &classes));

    // Link arguments in order: the resource objects of the modules cxx-qt links, then each
    // plugin with its .prl dependencies. cxx-qt (`link_qt_object_files`) puts those objects
    // into its static library, where the linker drops them because nothing references
    // their static initializers; passed directly they are always linked. Directly linked
    // objects come before any archive, so the archive copies are never pulled in twice.
    let libs = qt.path("QT_INSTALL_LIBS");
    let mut args: Vec<String> = Vec::new();
    let mut objects_seen = HashSet::new();
    let mut push = |args: &mut Vec<String>, w: String| {
        if !is_object(&w) || objects_seen.insert(w.clone()) {
            args.push(w);
        }
    };
    for m in modules {
        for w in qt.prl_libs(&libs.join(qt.linker.static_lib(&format!("Qt6{m}")))) {
            if is_object(&w) {
                push(&mut args, w);
            }
        }
    }

    // Q_IMPORT_PLUGIN for every plugin, compiled to an object file that is linked
    // directly as well.
    let mut cpp = String::from("// Generated by build_static_qt.rs\n#include <QtCore/QtPlugin>\n\n");
    let mut seen = HashSet::new();
    for p in &plugins {
        if !seen.insert(p.class.clone()) {
            continue;
        }
        cpp.push_str(&format!("Q_IMPORT_PLUGIN({})\n", p.class));
        push(&mut args, p.lib.to_string_lossy().into_owned());
        for w in qt.prl_libs(&p.lib) {
            push(&mut args, w);
        }
    }
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let src = out_dir.join("static_qt_plugins.cpp");
    fs::write(&src, cpp).expect("write static_qt_plugins.cpp");
    let mut build = cc::Build::new();
    build.cpp(true).std("c++17").include(qt.path("QT_INSTALL_HEADERS")).include(qt.path("QT_INSTALL_HEADERS").join("QtCore"));
    if qt.linker == Linker::Msvc {
        // Qt's headers require both (qcompilerdetection.h static_asserts /permissive-;
        // __cplusplus is only correct with /Zc:__cplusplus); cxx-qt-build passes the same.
        build.flag("/Zc:__cplusplus").flag("/permissive-");
    }
    let objects = build.file(&src).compile_intermediates();

    for o in objects {
        println!("cargo::rustc-link-arg={}", o.display());
    }
    if qt.linker == Linker::Gnu {
        static_runtime(&out_dir);
        // LIBRARY_PATH names the directories of static libraries (the Linux build image:
        // /usr/local/lib). gcc searches them only after its standard directories, where
        // the shared system libraries of the same names are found first; as -L they come
        // before those.
        if let Some(paths) = env::var_os("LIBRARY_PATH") {
            for dir in env::split_paths(&paths).filter(|d| d.is_dir()) {
                println!("cargo::rustc-link-search=native={}", dir.display());
            }
        }
        println!("cargo::rerun-if-env-changed=LIBRARY_PATH");
    }
    // GNU linkers: order-independent, plugins reference module libraries listed before them.
    let group = qt.linker == Linker::Gnu;
    if group {
        println!("cargo::rustc-link-arg=-Wl,--start-group");
    }
    for a in args {
        println!("cargo::rustc-link-arg={a}");
    }
    if group {
        println!("cargo::rustc-link-arg=-Wl,--end-group");
    }
    println!("cargo::rerun-if-env-changed=QMAKE");
    eprintln!("static Qt: linked {} plugins", seen.len());
}
