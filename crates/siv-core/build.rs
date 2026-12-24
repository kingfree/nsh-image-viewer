// Simple Image Viewer - A high-performance, cross-platform image viewer
// Copyright (C) 2024-2026 Simple Image Viewer Contributors
//
// This program is free software: you can redistribute it and/or modify
// it under the terms of the GNU General Public License as published by
// the Free Software Foundation, either version 3 of the License, or
// (at your option) any later version.
//
// This program is distributed in the hope that it will be useful,
// but WITHOUT ANY WARRANTY; without even the implied warranty of
// MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
// GNU General Public License for more details.
//
// You should have received a copy of the GNU General Public License
// along with this program.  If not, see <https://www.gnu.org/licenses/>.
//
// nsh-image-viewer: build script for the extracted siv-core library. It carries the
// upstream native build steps the moved modules need (Windows WASAPI audio helper,
// Linux libstdc++ link args), without the upstream binary's icon/PE resources and
// without depending on wgpu/eframe.

fn linux_link_libstdcxx_a_last() {
    println!("cargo:rerun-if-env-changed=CXX");

    let cxx = std::env::var("CXX").unwrap_or_else(|_| "g++".to_string());
    let output = std::process::Command::new(&cxx)
        .arg("-print-file-name=libstdc++.a")
        .output()
        .unwrap_or_else(|e| panic!("siv-core (linux): failed to run `{cxx} -print-file-name=libstdc++.a`: {e}"));

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        panic!(
            "siv-core (linux): `{cxx} -print-file-name=libstdc++.a` failed with {}: {stderr}",
            output.status
        );
    }

    let path_str = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if path_str.is_empty() || path_str == "libstdc++.a" {
        panic!(
            "siv-core (linux): `{cxx}` did not resolve libstdc++.a (got {path_str:?}). \
             Install libstdc++ dev/static for your toolchain or set CXX."
        );
    }

    let libstd = std::path::Path::new(&path_str);
    if !libstd.is_file() {
        panic!(
            "siv-core (linux): libstdc++.a not found at {} (from `{cxx} -print-file-name=libstdc++.a`)",
            libstd.display()
        );
    }

    let p = libstd.display();
    println!("cargo:rustc-link-arg={}", p);
    println!("cargo:rustc-link-arg={}", p);
}

fn main() {
    let manifest_dir = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/audio_helper.cpp");

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os == "linux" {
        let locales = manifest_dir.join("../../locales");
        println!("cargo:rerun-if-changed={}", locales.display());
        linux_link_libstdcxx_a_last();
    }

    #[cfg(target_os = "windows")]
    if target_os == "windows" {
        let mut b = cc::Build::new();
        b.cpp(true);
        b.file("src/audio_helper.cpp");

        let target_features = std::env::var("CARGO_CFG_TARGET_FEATURE").unwrap_or_default();
        b.static_crt(target_features.contains("crt-static"));

        b.compile("audio_helper");

        println!("cargo:rustc-link-lib=ole32");
        println!("cargo:rustc-link-lib=uuid");
        println!("cargo:rustc-link-lib=dbghelp");
    }
}
