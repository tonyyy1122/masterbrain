//! Knows enough about .NET projects to write a first `masterbrain.toml` and to
//! keep Windows-only ones on Windows.

use crate::t;
use std::path::{Path, PathBuf};

#[derive(Debug, Default, PartialEq)]
pub struct Found {
    /// The .sln, .slnx or project file to build, relative to the folder.
    pub entry: String,
    /// Any project in the old format, which needs MSBuild from Visual Studio.
    pub old_style: bool,
    pub windows_only: Option<String>,
    pub tests: bool,
}

fn find(dir: &Path, exts: &[&str]) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = ignore::WalkBuilder::new(dir)
        .require_git(false)
        .max_depth(Some(8))
        .build()
        .flatten()
        .filter(|e| e.file_type().is_some_and(|t| t.is_file()))
        .map(|e| e.into_path())
        .filter(|p| p.extension().and_then(|e| e.to_str()).is_some_and(|e| exts.contains(&e.to_lowercase().as_str())))
        .collect();
    v.sort_by_key(|p| (p.components().count(), p.clone()));
    v
}

/// The text inside every `<name>...</name>`, lower-cased.
fn values(xml: &str, name: &str) -> Vec<String> {
    let (xml, open, close) = (xml.to_lowercase(), format!("<{name}>"), format!("</{name}>"));
    let mut out = vec![];
    let mut rest = xml.as_str();
    while let Some(i) = rest.find(&open) {
        rest = &rest[i + open.len()..];
        let Some(j) = rest.find(&close) else { break };
        out.push(rest[..j].trim().to_string());
        rest = &rest[j..];
    }
    out
}

fn is_old_style(xml: &str) -> bool {
    let xml = xml.to_lowercase();
    !(xml.contains("<project sdk=") || xml.contains("<sdk name=") || xml.contains(" sdk=\"microsoft"))
}

/// Why a project file can only be built on Windows, if so.
fn reason(xml: &str) -> Option<String> {
    if let Some(v) = values(xml, "targetframeworkversion").first() {
        return Some(format!(".NET Framework {v}"));
    }
    let targets = values(xml, "targetframework")
        .into_iter()
        .chain(values(xml, "targetframeworks").into_iter().flat_map(|v| v.split(';').map(|s| s.trim().to_string()).collect::<Vec<_>>()));
    for t in targets {
        // net48, net472 and so on. Newer ones are written with a dot, as net8.0.
        let framework = t.strip_prefix("net").is_some_and(|v| v.len() >= 2 && v.bytes().all(|b| b.is_ascii_digit()));
        if framework || t.contains("-windows") {
            return Some(t);
        }
    }
    for flag in ["usewpf", "usewindowsforms"] {
        if values(xml, flag).iter().any(|v| v == "true") {
            return Some(if flag == "usewpf" { "WPF" } else { "Windows Forms" }.into());
        }
    }
    None
}

fn read(p: &Path) -> String {
    // Old project files are often saved with a byte order mark, sometimes as UTF-16.
    let raw = std::fs::read(p).unwrap_or_default();
    match raw.as_slice() {
        [0xff, 0xfe, rest @ ..] => String::from_utf16_lossy(&rest.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>()),
        _ => String::from_utf8_lossy(&raw).into_owned(),
    }
}

const PROJECTS: &[&str] = &["csproj", "vbproj", "fsproj"];

pub fn windows_only(dir: &Path) -> Option<String> {
    let shared = [dir.join("Directory.Build.props")];
    find(dir, PROJECTS).iter().chain(shared.iter()).find_map(|p| reason(&read(p)))
}

pub fn detect(dir: &Path) -> Option<Found> {
    let projects = find(dir, PROJECTS);
    if projects.is_empty() {
        return None;
    }
    let entry = find(dir, &["sln", "slnx"]).into_iter().next().unwrap_or_else(|| projects[0].clone());
    let texts: Vec<String> = projects.iter().map(|p| read(p)).collect();
    Some(Found {
        entry: entry.strip_prefix(dir).ok()?.to_string_lossy().replace('\\', "/"),
        old_style: texts.iter().any(|t| is_old_style(t)),
        windows_only: texts.iter().find_map(|t| reason(t)),
        tests: texts.iter().any(|t| {
            let t = t.to_lowercase();
            t.contains("microsoft.net.test.sdk") || t.contains("<istestproject>true")
        }),
    })
}

/// A first `masterbrain.toml` for a folder, for the person to look over.
pub fn template(dir: &Path) -> String {
    let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "my-project".into());
    let q = |s: &str| toml::Value::String(s.to_string()).to_string();
    let head = t!(
        "# masterbrain 的项目设置。改了任务以后，要在主机或管理装置上重新核准。\nproject = {}\n",
        "# masterbrain project settings. After a task is changed it has to be approved again.\nproject = {}\n",
        q(&name)
    );
    let Some(f) = detect(dir) else {
        let note =
            t!("# 没认出项目类型，请把 run 换成你平常的编译命令。", "# The kind of project was not recognised; replace run with your usual build command.");
        return format!(
            "{head}flow = [\"build\"]\n\n{note}\n[tasks.build]\nkind = \"build\"\nneeds = {{ memory_mb = 4096, cpus = 2 }}\noutputs = [\"dist/**\"]\nsteps = [\n  {{ name = \"build\", run = [\"make\"] }},\n]\n"
        );
    };
    let entry = q(&f.entry);
    let os = if f.old_style || f.windows_only.is_some() { ", os = \"windows\"" } else { "" };
    let (restore, build, compile) = (t!("还原套件", "restore packages"), t!("编译", "build"), t!("测试", "test"));
    let steps = if f.old_style {
        format!(
            "  {{ name = {r}, run = [\"msbuild\", {entry}, \"/t:Restore\", \"/p:RestorePackagesConfig=true\", \"/nologo\"] }},\n  {{ name = {b}, run = [\"msbuild\", {entry}, \"/p:Configuration=Release\", \"/m\", \"/nr:false\", \"/nologo\", \"/v:minimal\"] }},\n",
            r = q(&restore),
            b = q(&build)
        )
    } else {
        format!(
            "  {{ name = {r}, run = [\"dotnet\", \"restore\", {entry}] }},\n  {{ name = {b}, run = [\"dotnet\", \"build\", {entry}, \"-c\", \"Release\", \"--no-restore\", \"--nologo\"] }},\n",
            r = q(&restore),
            b = q(&build)
        )
    };
    // `dotnet test` cannot build old-style projects, so only offer it where it works.
    let with_tests = f.tests && !f.old_style;
    let flow = if with_tests { "[\"build\", \"test\"]" } else { "[\"build\"]" };
    let mem = t!(
        "# memory_mb 先填估计值，跑过几次后 masterbrain 会建议更准的数字。",
        "# Start with a guess for memory_mb; masterbrain suggests a better number after a few runs."
    );
    let mut out = format!(
        "{head}flow = {flow}\n\n{mem}\n[tasks.build]\nkind = \"build\"\nneeds = {{ memory_mb = 4096, cpus = 4{os} }}\ntimeout_minutes = 60\noutputs = [\"**/bin/Release/**\"]\nsteps = [\n{steps}]\n"
    );
    if with_tests {
        out += &format!(
            "\n[tasks.test]\nkind = \"test\"\nneeds = {{ memory_mb = 4096, cpus = 4{os} }}\ntimeout_minutes = 60\nsteps = [\n  {{ name = {}, run = [\"dotnet\", \"test\", {entry}, \"-c\", \"Release\", \"--nologo\"] }},\n]\n",
            q(&compile)
        );
    }
    out
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::project::{FILE, Project};
    use crate::testutil::{temp, write};

    pub const OLD: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<Project ToolsVersion="15.0" DefaultTargets="Build" xmlns="http://schemas.microsoft.com/developer/msbuild/2003">
  <PropertyGroup><OutputType>WinExe</OutputType><TargetFrameworkVersion>v4.7.2</TargetFrameworkVersion></PropertyGroup>
</Project>"#;

    #[test]
    fn tells_windows_only_projects_apart() {
        let sdk = |x: &str| format!("<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup>{x}</PropertyGroup></Project>");
        for (xml, windows) in [
            (OLD.to_string(), true),
            (sdk("<TargetFramework>net48</TargetFramework>"), true),
            (sdk("<TargetFrameworks>net8.0;net472</TargetFrameworks>"), true),
            (sdk("<TargetFramework>net8.0-windows</TargetFramework>"), true),
            (sdk("<TargetFramework>net8.0-windows10.0.19041.0</TargetFramework>"), true),
            (sdk("<TargetFramework>net8.0</TargetFramework><UseWPF>true</UseWPF>"), true),
            (sdk("<TargetFramework>net10.0</TargetFramework>"), false),
            (sdk("<TargetFrameworks>net8.0;netstandard2.0</TargetFrameworks>"), false),
        ] {
            assert_eq!(reason(&xml).is_some(), windows, "{xml}");
        }
    }

    #[test]
    fn writes_settings_that_load_for_both_kinds() {
        let d = temp();
        write(d.path(), "Erp.sln", "");
        write(d.path(), "Main/Main.csproj", OLD);
        write(d.path(), FILE, &template(d.path()));
        let p = Project::load(d.path()).unwrap();
        assert_eq!(p.tasks["build"].steps[1].run[..2], ["msbuild", "Erp.sln"]);
        assert_eq!(p.tasks["build"].needs.os, "windows");

        let d = temp();
        write(
            d.path(),
            "My App/My App.csproj",
            "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><TargetFramework>net8.0</TargetFramework></PropertyGroup><ItemGroup><PackageReference Include=\"Microsoft.NET.Test.Sdk\" /></ItemGroup></Project>",
        );
        write(d.path(), FILE, &template(d.path()));
        let p = Project::load(d.path()).unwrap();
        assert_eq!(p.tasks["build"].steps[1].run[..3], ["dotnet", "build", "My App/My App.csproj"]);
        assert_eq!((p.tasks["build"].needs.os.as_str(), p.flow.len()), ("", 2));

        let d = temp();
        write(d.path(), FILE, &template(d.path()));
        Project::load(d.path()).unwrap();
    }
}
