//! Names of sources that TeX had no letters for. On Windows, pdfTeX and XeTeX
//! write names to the SyncTeX file in the code page of the system, with a `?`
//! for each character that has none there: a chapter with a Chinese name is
//! `???.tex` on an English Windows, and so is the next one. The list of files
//! that latexmk has TeX write (`main.fls`) has them right, in the same order.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Puts the names back in `names`, all those of a SyncTeX file, in the order
/// TeX opened them and the main file first. `synctex` is that file. What
/// could be one of several stays as it is.
pub fn restore(names: &mut [&mut String], synctex: &Path) {
    if !names.iter().any(|n| n.contains('?')) {
        return;
    }
    let dir = synctex.parent().unwrap_or(Path::new(""));
    let here = dir.to_string_lossy();
    let file = synctex.file_name().unwrap_or_default().to_string_lossy();
    let job = file.trim_end_matches(".gz").trim_end_matches(".synctex");
    // The folder TeX ran in, as written: names below it have `/./` after it.
    let main = names[0].rsplit_once('/').map(|(folder, _)| folder);
    let run_in = names.iter().find_map(|n| Some(n.split_once("/./")?.0));
    let run_in = run_in.or(main).map_or(String::new(), |f| format!("{f}/"));
    let depth = segments(&run_in).len();
    // The list is next to that file, or where the main `.aux` file is.
    let aux = names.iter().find_map(|n| {
        let mut folder = Name::new(n);
        let file = folder.0.pop()?;
        folder.set_start(&here, depth);
        is_written_as(&format!("{job}.aux"), &file).then(|| dir.join(folder.0.join("/")))
    });
    let mut dirs = [Some(dir), aux.as_deref()].into_iter().flatten();
    let list = dirs.find_map(|d| list_of(&d.join(format!("{job}.fls")), synctex));
    let list = list.unwrap_or_default();
    let listed_folder = list.lines().find_map(|line| line.strip_prefix("PWD "));
    let list = files_read(&list);

    let all: Vec<String> = names.iter().map(|n| n.to_string()).collect();
    for (i, written) in all.iter().enumerate() {
        // On other systems a `?` can be one.
        let is_there = || dir.join(written).exists();
        if !written.contains('?') || all[..i].contains(written) || is_there() {
            continue;
        }
        let same: Vec<usize> = (i..all.len()).filter(|&j| all[j] == *written).collect();
        let mut fitting = fitting(&list, written, &run_in);
        let is_listed = !fitting.is_empty();
        // The main file is the first there.
        let main = fitting.first().filter(|_| i == 0).copied();
        fitting.retain(|f| main.is_none_or(|main| f.name != main.name));
        let mut read: Vec<&Listed> = main.into_iter().collect();
        read.extend(in_order(&fitting, same.len() - read.len()));
        for (n, &j) in same.iter().enumerate() {
            let mut name = Name::new(written);
            if let Some(file) = read.get(n) {
                name.set_end(&segments(file.name));
            }
            // The folder TeX ran in is the same one for all names: as the list
            // has it, or else as it came out for the main file.
            for folder in [listed_folder.unwrap_or_default(), &*names[0], &*here] {
                name.set_start(folder, depth);
            }
            if j == 0 {
                name.set_main(job);
            }
            // What is there does not say which of several it is. If the list
            // does, this is for the folders.
            if read.get(n).is_some() || !is_listed && same.len() == 1 {
                name.look_up(dir);
            }
            *names[j] = name.0.join("/");
        }
    }
}

/// Whether TeX can have written the name `name` as `written`.
pub fn is_written_as(name: &str, written: &str) -> bool {
    let mut written = written.chars();
    name.chars().all(|c| match written.next() {
        Some('?') if !c.is_ascii() => {
            // One for each half of what takes two in UTF-16.
            c.len_utf16() == 1 || written.next() == Some('?')
        }
        Some(w) => w.eq_ignore_ascii_case(&c),
        None => false,
    }) && written.next().is_none()
}

/// The list of files `fls`, if the run of TeX that wrote `synctex` wrote it.
/// Another run may have been stopped, or may not be over yet, or the document
/// was compiled without a list since. TeX reads the `.aux` file it has written
/// again, which is the last in the list, and then closes `synctex`: XeTeX only
/// when the PDF is done, which can take a while.
fn list_of(fls: &Path, synctex: &Path) -> Option<String> {
    let list = std::fs::read(fls).ok()?;
    let time = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    if let (Some(listed), Some(end)) = (time(fls), time(synctex)) {
        let start = time(&fls.with_extension("aux")).map_or(end, |aux| aux.min(end));
        let second = Duration::from_secs(1);
        if listed + second < start || listed > end + second {
            return None;
        }
    }
    Some(String::from_utf8_lossy(&list).into_owned())
}

/// A line of the list of files.
struct Listed<'a> {
    /// Whether it starts with `./`: then TeX most likely only looked for the
    /// file. It opens it as `name`, unless the source has `./name`, too.
    dotted: bool,
    /// The name without that.
    name: &'a str,
}

/// The files a list says TeX looked for and read, in that order.
fn files_read(list: &str) -> Vec<Listed<'_>> {
    let files = list.lines().filter_map(|line| line.strip_prefix("INPUT "));
    // The others are not looked for here.
    let files = files.filter(|file| !file.is_ascii()).map(str::trim_end);
    let listed = files.map(|file| Listed {
        dotted: file.starts_with("./"),
        name: file.strip_prefix("./").unwrap_or(file),
    });
    listed.collect()
}

/// The lines of `list` that the name `written` can be of. They can be relative
/// to the folder `run_in`.
fn fitting<'a>(list: &'a [Listed<'a>], written: &str, run_in: &str) -> Vec<&'a Listed<'a>> {
    // TeX writes `/./` before what it found in its own folder, which is not in
    // the list with its whole path.
    let ways = match written.split_once("/./") {
        Some((_, name)) => [Some(name), None],
        None => {
            let name = written.strip_prefix("./").unwrap_or(written);
            [Some(name), written.strip_prefix(run_in)]
        }
    };
    let fits = |f: &&Listed| ways.iter().flatten().any(|w| is_written_as(f.name, w));
    list.iter().filter(fits).collect()
}

/// The files that `n` names written alike are of, in the order TeX read them,
/// or none if the lines `fitting` do not say it. There can be more files than
/// names: TeX also lists what it only looks for (`\IfFileExists`, `\include`
/// with `\includeonly`) or shows (`\verbatiminput`). And a file can be there
/// more often than it was read: `\subfile` and `\import` first open it to see
/// whether it is there, and so did all of LaTeX until 2022.
///
/// The rule: each name stands for as many openings of one file as the others,
/// or else for one reading, and there are neither more nor fewer of them.
fn in_order<'a>(fitting: &[&'a Listed<'a>], n: usize) -> Vec<&'a Listed<'a>> {
    let opened = |run: &[&Listed]| run.iter().filter(|f| !f.dotted).count();
    let runs: Vec<_> = fitting.chunk_by(|a, b| a.name == b.name).collect();
    // One file, unless the list is not complete. It can be read as `./name`
    // after it was as `name`.
    if let [run] = runs[..] {
        let times = match opened(run) {
            0 => run.len(),
            times => times + usize::from(run[run.len() - 1].dotted),
        };
        return if times >= n {
            vec![run[0]; n]
        } else {
            Vec::new()
        };
    }
    // The most lines in a row of each file that is there as `name`.
    let mut lines: HashMap<&str, usize> = HashMap::new();
    for run in runs.iter().filter(|run| opened(run) > 0) {
        let most = lines.entry(run[0].name).or_default();
        *most = run.len().max(*most);
    }
    let least = lines.values().copied().min().unwrap_or(0);

    let mut openings = Vec::new();
    let mut readings = Vec::new();
    for run in runs {
        // `./name` alone is TeX reading what the source has as `./name` if it
        // is there about as often as others are: if TeX only looks for a file,
        // it is there less than half as often. One that is also there as
        // `name` is most likely that one.
        let share = if lines.contains_key(run[0].name) {
            1
        } else {
            2
        };
        let times = opened(run).max(usize::from(share * run.len() >= least));
        openings.extend(vec![run[0]; times]);
        // Opened again after another look for it, it is the same reading;
        // without one, it can be another.
        let again = run.windows(2).filter(|l| !l[0].dotted && !l[1].dotted);
        readings.extend(vec![run[0]; times.min(1) + again.count()]);
    }
    for files in [openings, readings] {
        let times = files.len() / n.max(1);
        let is_one = |files: &[&Listed]| files.iter().all(|f| f.name == files[0].name);
        if times > 0 && times * n == files.len() && files.chunks(times).all(is_one) {
            return files.into_iter().step_by(times).collect();
        }
    }
    Vec::new()
}

/// The folders and the file in a path, without those that say nothing.
fn segments(path: &str) -> Vec<&str> {
    let all = path.split(['/', '\\']);
    all.filter(|s| !matches!(*s, "" | ".")).collect()
}

/// A name in the making: what is between its slashes.
struct Name(Vec<String>);

impl Name {
    fn new(written: &str) -> Name {
        Name(written.split('/').map(str::to_owned).collect())
    }

    /// The segments that say something.
    fn known(&mut self) -> impl DoubleEndedIterator<Item = &mut String> {
        let all = self.0.iter_mut();
        all.filter(|s| !matches!(s.as_str(), "" | "."))
    }

    fn set_end(&mut self, file: &[&str]) {
        for (segment, f) in self.known().rev().zip(file.iter().rev()) {
            *segment = (*f).to_owned();
        }
    }

    /// The folders it has in common with `path`, `depth` at most: those down to
    /// the one TeX ran in. Below that, `path` can be another one.
    fn set_start(&mut self, path: &str, depth: usize) {
        for (segment, d) in self.known().zip(segments(path)).take(depth) {
            if !is_written_as(d, segment) {
                break;
            }
            *segment = d.to_owned();
        }
    }

    /// The main file is called like the SyncTeX file.
    fn set_main(&mut self, job: &str) {
        if let Some(last) = self.known().next_back() {
            let ending = last.rfind('.').map_or("", |i| &last[i..]);
            let name = format!("{job}{ending}");
            if is_written_as(&name, last) {
                *last = name;
            }
        }
    }

    /// Without a list: what is there, if one file alone fits.
    fn look_up(&mut self, dir: &Path) {
        for i in 0..self.0.len() {
            if !self.0[i].contains('?') {
                continue;
            }
            let folder = PathBuf::from(self.0[..i].join("/") + "/");
            let folder = if i == 0 {
                dir.to_owned()
            } else {
                dir.join(folder)
            };
            let Ok(entries) = std::fs::read_dir(&folder) else {
                return;
            };
            let names = entries.flatten().map(|e| e.file_name());
            let names = names.filter_map(|n| n.into_string().ok());
            let names = names.filter(|n| is_written_as(n, &self.0[i]));
            let mut names: Vec<String> = names.collect();
            if names.len() > 1 {
                names.retain(|n| holds(&folder.join(n), &self.0[i + 1..]));
            }
            let [name] = &mut names[..] else {
                return;
            };
            self.0[i] = std::mem::take(name);
        }
    }
}

/// Whether there is a file in `folder` that can have been written as `rest`.
fn holds(folder: &Path, rest: &[String]) -> bool {
    let Some((first, rest)) = rest.split_first() else {
        return true;
    };
    if matches!(first.as_str(), "." | "..") {
        return holds(&folder.join(first), rest);
    }
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    entries.into_iter().any(|e| {
        let name = e.file_name();
        is_written_as(&name.to_string_lossy(), first) && holds(&e.path(), rest)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn restored(names: &[&str], synctex: &Path) -> Vec<String> {
        let mut names: Vec<String> = names.iter().map(|n| n.to_string()).collect();
        restore(&mut names.iter_mut().collect::<Vec<_>>(), synctex);
        names
    }

    #[test]
    fn letters_without_a_code_are_question_marks() {
        assert!(is_written_as("第一章.tex", "???.tex"));
        assert!(!is_written_as("第一章.tex", "??.tex"));
        assert!(!is_written_as("第一章.tex", "????.tex"));
        assert!(!is_written_as("one.tex", "???.tex"));
        assert!(is_written_as("Résumé 一.tex", "résumé ?.tex"));
        assert!(is_written_as("a𠮷.tex", "a??.tex"));
        assert!(!is_written_as("a𠮷", "a?"));
    }

    /// As TeX Live 2026 writes them on an English Windows.
    #[test]
    fn names_come_back_from_the_list_of_files() {
        let dir = std::env::temp_dir().join(format!("texpeek-fls-{}", std::process::id()));
        let dir = dir.join("论文 v2");
        std::fs::create_dir_all(&dir).unwrap();
        let list = "PWD C:/x\nINPUT C:/texlive/texmf.cnf\nINPUT ./parts/绪论.aux\n\
            INPUT parts/绪论.aux\nOUTPUT parts/附录.aux\nINPUT ./parts/第一章.tex\n\
            INPUT ./parts/第一章.tex\nINPUT parts/第一章.tex\nINPUT parts/第二章.tex\n\
            INPUT ./parts/绪论.tex\nINPUT ./parts/绪论.aux\n";
        std::fs::write(dir.join("报告.fls"), list).unwrap();
        let d = dir.to_string_lossy().replace('\\', "/");
        let written = d.replace("论文", "??");
        let names = [
            "??.tex",
            "./main.aux",
            "./parts/??.aux",
            "./parts/???.tex",
            "./parts/???.tex",
            "./parts/??.tex",
            "./parts/??.aux",
            "/elsewhere/?.tex",
        ];
        let names = names.map(|n| match n.strip_prefix('/') {
            Some(_) => n.to_owned(),
            None => format!("{written}/{n}"),
        });
        let names = names.each_ref().map(|n| n.as_str());
        let expected = [
            "报告.tex",
            "./main.aux",
            "./parts/绪论.aux",
            "./parts/第一章.tex",
            "./parts/第二章.tex",
            "./parts/绪论.tex",
            "./parts/绪论.aux",
        ];
        let restored = restored(&names, &dir.join("报告.synctex.gz"));
        assert_eq!(restored[7], "/elsewhere/?.tex");
        assert_eq!(restored[..7], expected.map(|n| format!("{d}/{n}")));
        std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }

    #[test]
    fn names_come_back_from_the_folder_if_one_alone_fits() {
        let dir = std::env::temp_dir().join(format!("texpeek-dir-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("章节")).unwrap();
        std::fs::write(dir.join("章节/绪论.tex"), "").unwrap();
        let d = dir.to_string_lossy().replace('\\', "/");
        let full = format!("{d}/./??/??.tex");
        let names = ["main.tex", &full, "??/??.tex", "??/???.tex"];
        let synctex = dir.join("main.synctex");
        let found = restored(&names, &synctex);
        assert_eq!(found[1], format!("{d}/./章节/绪论.tex"));
        assert_eq!(found[2], "章节/绪论.tex");
        // None of that length; then two that fit.
        assert_eq!(found[3], "章节/???.tex");
        std::fs::write(dir.join("章节/附录.tex"), "").unwrap();
        assert_eq!(restored(&names, &synctex)[2], "章节/??.tex");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A project with these files, and a list of files with these lines if
    /// there are some, both removed again. The names are below `C:/x/./`.
    fn in_project(files: &[&str], list: &[&str], names: &[&str]) -> Vec<String> {
        static COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("texpeek-list-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for file in files {
            std::fs::create_dir_all(dir.join(file).parent().unwrap()).unwrap();
            std::fs::write(dir.join(file), "").unwrap();
        }
        let d = dir.to_string_lossy().replace('\\', "/");
        let run_in = if list.is_empty() { &d } else { "C:/x" };
        if !list.is_empty() {
            let lines = list.iter().map(|f| format!("INPUT {f}\n"));
            std::fs::write(dir.join("main.fls"), lines.collect::<String>()).unwrap();
        }
        let full = ["main.tex"].iter().chain(names);
        let full: Vec<String> = full.map(|n| format!("{run_in}/./{n}")).collect();
        let full: Vec<&str> = full.iter().map(|n| n.as_str()).collect();
        // The PDF is next to the first file.
        let out = files
            .first()
            .and_then(|f| dir.join(f).parent().map(Path::to_owned));
        let out = out.filter(|_| list.is_empty()).unwrap_or(dir.clone());
        let found = restored(&full, &out.join("main.synctex.gz"));
        std::fs::remove_dir_all(&dir).unwrap();
        let start = format!("{run_in}/./");
        let found = found[1..].iter().map(|n| n.replacen(&start, "", 1));
        found.collect()
    }

    /// The lines of a list: each name as many times as TeX has it in a row.
    fn lines<'a>(names: &[(&'a str, usize)]) -> Vec<&'a str> {
        let all = names.iter().flat_map(|&(name, n)| vec![name; n]);
        all.collect()
    }

    /// `\subfile`, `\import` and LaTeX of 2020 to 2022 open a file twice.
    #[test]
    fn files_opened_twice_are_told_apart() {
        let (a, b) = ("章节/第一章.tex", "章节/第二章.tex");
        let (at_a, at_b) = ("./章节/第一章.tex", "./章节/第二章.tex");
        let names = ["??/???.tex"; 3];
        // `\subfile{章节/第一章} \subfile{章节/第二章}`
        let twice = [(at_a, 2), (a, 1), (at_a, 2), (a, 1)];
        let and_twice = [(at_b, 2), (b, 1), (at_b, 2), (b, 1)];
        let list = lines(&[twice, and_twice].concat());
        assert_eq!(in_project(&[], &list, &names[1..]), [a, b]);
        // `\subfile{章节/第一章} \input{章节/第二章}`, and with `./`
        for once in [&[(at_b, 4), (b, 1)][..], &[(at_b, 5)]] {
            let list = lines(&[&twice, once].concat());
            assert_eq!(in_project(&[], &list, &names[1..]), [a, b]);
        }
        // `\input{章节/第一章} \input{章节/第一章} \input{章节/第二章}`
        let again = [(a, 2)];
        let list = lines(&[&twice[..], &again, &and_twice].concat());
        assert_eq!(in_project(&[], &list, &names), [a, a, b]);
        // LaTeX before that did not look for it first: with `\input` of the
        // first one twice and `\verbatiminput` of the second, it is not clear.
        let list = lines(&[(a, 2), (b, 2)]);
        assert_eq!(in_project(&[], &list, &names[1..]), [a, b]);
        let list = lines(&[(a, 4), (b, 2)]);
        assert_eq!(in_project(&[], &list, &names[1..]), names[1..]);
    }

    /// Of what TeX looks for and does not read there are few lines.
    #[test]
    fn what_includeonly_leaves_out_does_not_count() {
        let list = lines(&[
            ("./附录.tex", 2),
            ("./结论.tex", 2),
            ("./绪论.tex", 2),
            ("./附录.tex", 4),
            ("附录.tex", 1),
            ("./结论.tex", 4),
            ("结论.tex", 1),
        ]);
        let found = in_project(&[], &list, &["??.tex", "??.tex"]);
        assert_eq!(found, ["附录.tex", "结论.tex"]);
    }

    /// `\input{./示例} \verbatiminput{代码.tex}`: the second one is there as
    /// `name`, but it is not the one that was read.
    #[test]
    fn a_file_with_a_dot_in_the_source_counts() {
        let list = lines(&[("./示例.tex", 5), ("./代码.tex", 2), ("代码.tex", 1)]);
        assert_eq!(in_project(&[], &list, &["??.tex"]), ["??.tex"]);
        // `\input{附录} \import{./}{绪论}`
        let list = lines(&[
            ("./附录.tex", 4),
            ("附录.tex", 1),
            ("./绪论.tex", 2),
            ("././绪论.tex", 1),
            ("./绪论.tex", 2),
            ("././绪论.tex", 1),
        ]);
        let found = in_project(&[], &list, &["??.tex", "./??.tex"]);
        assert_eq!(found[1], "./绪论.tex");
    }

    /// A list that TeX is still writing: it has the first chapter alone.
    #[test]
    fn a_list_with_too_few_files_is_not_used() {
        let list = lines(&[("./第一章.tex", 4), ("第一章.tex", 1)]);
        let names = ["???.tex"; 3];
        assert_eq!(in_project(&[], &list, &names), names);
        assert_eq!(in_project(&[], &list, &names[2..]), ["第一章.tex"]);
    }

    /// In a folder that has a name TeX had no letters for, too: `latexmk` with
    /// the whole path of `论文.tex`, and without a list.
    #[test]
    fn names_in_a_folder_without_a_name_are_not_taken_for_others() {
        let dir = std::env::temp_dir().join(format!("texpeek-user-{}", std::process::id()));
        let dir = dir.join("张三");
        std::fs::create_dir_all(&dir).unwrap();
        let d = dir.to_string_lossy().replace('\\', "/");
        let w = d.replace("张三", "??");
        let list = format!(
            "INPUT {d}/论文.tex\nINPUT ./绪论.tex\nINPUT 绪论.tex\nINPUT ./附录.tex\n\
            INPUT 附录.tex\n"
        );
        std::fs::write(dir.join("论文.fls"), list).unwrap();
        let (main, chapter) = (format!("{w}/??.tex"), format!("{w}/./??.tex"));
        let found = restored(&[&main, &chapter, &chapter], &dir.join("论文.synctex.gz"));
        let expected = ["论文.tex", "./绪论.tex", "./附录.tex"];
        assert_eq!(found, expected.map(|n| format!("{d}/{n}")));
        // One of two is in the folder: it can be either.
        std::fs::remove_file(dir.join("论文.fls")).unwrap();
        std::fs::write(dir.join("绪论.tex"), "").unwrap();
        let found = restored(&[&main, &chapter, &chapter], &dir.join("论文.synctex.gz"));
        assert_eq!(
            found[1..],
            [format!("{d}/./??.tex"), format!("{d}/./??.tex")]
        );
        std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }

    /// The PDF is not where it was compiled, so that the folders above it do not
    /// say what TeX had no letters for: the list does, in the line of the folder
    /// or in that of the main file.
    #[test]
    fn the_folder_tex_ran_in_is_the_same_for_all_names() {
        let dir = std::env::temp_dir().join(format!("texpeek-start-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (folder, written) = ("C:/Users/张三/论文", "C:/Users/??/??");
        let names = ["main.tex", "./??.tex", "./intro.tex", "../??/??.tex"];
        let expected = ["main.tex", "./绪论.tex", "./intro.tex", "../共享/符号.tex"];
        let names = names.map(|n| format!("{written}/{n}"));
        let names = names.each_ref().map(|n| n.as_str());
        let whole = format!("{folder}/main.tex");
        for (pwd, main) in [(folder, "main.tex"), (written, &*whole)] {
            let list = format!(
                "PWD {pwd}\nINPUT {main}\nINPUT ./绪论.tex\nINPUT 绪论.tex\n\
                INPUT ../共享/符号.tex\n"
            );
            std::fs::write(dir.join("main.fls"), list).unwrap();
            let found = restored(&names, &dir.join("main.synctex.gz"));
            assert_eq!(found, expected.map(|n| format!("{folder}/{n}")));
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The same if the list does not say it, or without one, and with the PDF
    /// beside the folder of the document: that is the one with the files.
    #[test]
    fn the_folder_tex_ran_in_is_the_one_with_the_files() {
        let dir = std::env::temp_dir().join(format!("texpeek-beside-{}", std::process::id()));
        for f in ["论文/报告.tex", "论文/第一章.tex", "共享/符号.tex", "out/x"] {
            std::fs::create_dir_all(dir.join(f).parent().unwrap()).unwrap();
            std::fs::write(dir.join(f), "").unwrap();
        }
        let d = dir.to_string_lossy().replace('\\', "/");
        let names = ["??.tex", "???.tex"].map(|n| format!("{d}/??/./{n}"));
        let names = names.each_ref().map(|n| n.as_str());
        let expected = ["报告.tex", "第一章.tex"].map(|n| format!("{d}/论文/./{n}"));
        let synctex = dir.join("out/报告.synctex.gz");
        assert_eq!(restored(&names, &synctex), expected);
        let list = "INPUT 报告.tex\nINPUT ./第一章.tex\nINPUT 第一章.tex\n";
        std::fs::write(dir.join("out/报告.fls"), list).unwrap();
        assert_eq!(restored(&names, &synctex), expected);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// TeX also lists files it only looked for, and those it showed.
    #[test]
    fn files_that_were_not_typeset_do_not_count() {
        let names = ["??.tex", "??.tex"];
        let list = [
            "./附录.tex",
            "./绪论.tex",
            "绪论.tex",
            "./附录.tex",
            "附录.tex",
        ];
        assert_eq!(in_project(&[], &list, &names), ["绪论.tex", "附录.tex"]);
        // `\input{示例} \verbatiminput{代码.tex} \input{示例}`
        let list = [
            "./示例.tex",
            "示例.tex",
            "./代码.tex",
            "代码.tex",
            "示例.tex",
        ];
        assert_eq!(in_project(&[], &list, &names), names);
        // `\input{./绪论} \input{./附录}`
        let list = ["./绪论.tex", "./绪论.tex", "./附录.tex", "./附录.tex"];
        assert_eq!(in_project(&[], &list, &names), ["绪论.tex", "附录.tex"]);
    }

    #[test]
    fn files_in_other_folders_are_not_mixed_up() {
        let list = ["./附录.tex", "./parts/绪论.tex", "./parts/附录.tex"];
        let names = ["??.tex", "parts/??.tex", "parts/??.tex"];
        let expected = ["附录.tex", "parts/绪论.tex", "parts/附录.tex"];
        assert_eq!(in_project(&[], &list, &names), expected);
        let list = ["./摘要.tex", "./章节/绪论.tex", "./章节/总结.tex"];
        let names = ["??.tex", "??/??.tex", "??/??.tex"];
        let expected = ["摘要.tex", "章节/绪论.tex", "章节/总结.tex"];
        assert_eq!(in_project(&[], &list, &names), expected);
    }

    #[test]
    fn a_file_in_the_folder_is_not_two_sources() {
        // The other one was renamed since.
        let names = ["parts/???.tex", "parts/???.tex"];
        let files = ["main.tex", "parts/第二章.tex"];
        assert_eq!(in_project(&files, &[], &names), names);
        // The PDF is in a folder with a name as long as that of the chapters.
        let files = ["输出/main.pdf", "章节/绪论.tex"];
        assert_eq!(in_project(&files, &[], &["??/??.tex"]), ["章节/绪论.tex"]);
        if cfg!(unix) {
            let files = ["main.tex", "why?.tex", "why？.tex"];
            assert_eq!(in_project(&files, &[], &["why?.tex"]), ["why?.tex"]);
        }
    }

    /// Only the list of the same run counts: it can be in the folder of the
    /// `.aux` file.
    #[test]
    fn a_list_from_another_run_is_not_used() {
        let dir = std::env::temp_dir().join(format!("texpeek-run-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("temp")).unwrap();
        let list = "INPUT ./第一章.tex\nINPUT 第一章.tex\nINPUT ./第二章.tex\nINPUT 第二章.tex\n";
        let synctex = dir.join("main.synctex.gz");
        let names = ["main.tex", "./temp/main.aux", "./???.tex", "./???.tex"];
        std::fs::write(&synctex, "").unwrap();
        let time = std::fs::metadata(&synctex).unwrap().modified().unwrap();
        let write = |fls: &Path, time| {
            std::fs::write(fls, list).unwrap();
            let fls = std::fs::File::options().write(true).open(fls).unwrap();
            fls.set_modified(time).unwrap();
        };
        for other in [time - Duration::from_secs(9), time + Duration::from_secs(9)] {
            write(&dir.join("main.fls"), other);
            assert_eq!(restored(&names, &synctex), names);
        }
        write(&dir.join("temp/main.fls"), time);
        let found = restored(&names, &synctex);
        assert_eq!(found[2..], ["./第一章.tex", "./第二章.tex"]);
        // XeTeX closes the SyncTeX file when the PDF is done: long after the
        // list, which is not older than the `.aux` file.
        for (aux, used) in [(20, true), (5, false)] {
            write(&dir.join("temp/main.fls"), time - Duration::from_secs(19));
            write(&dir.join("temp/main.aux"), time - Duration::from_secs(aux));
            let found = restored(&names, &synctex);
            assert_eq!(found[2] == "./第一章.tex", used);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
