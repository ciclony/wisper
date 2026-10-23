//! Aprende com as correções do usuário: depois de um ditado, relê o campo em foco por
//! algum tempo (UI Automation, sem simular teclas) e compara com o texto inserido. Palavras
//! trocadas por outras parecidas (ex.: "cubernetes" → "Kubernetes") entram sozinhas no
//! Dicionário, com um aviso na barra flutuante. O texto lido fica só na memória; apenas a
//! palavra aprendida é salva.

use std::time::{Duration, Instant};

use crate::context;
use crate::engine::Shared;

const FIRST_READ: Duration = Duration::from_millis(800);
const POLL: Duration = Duration::from_secs(3);
const WATCH_FOR: Duration = Duration::from_secs(60);
const READ_TIMEOUT: Duration = Duration::from_millis(600);
const MAX_WORDS: usize = 400;

/// Acompanha o campo onde `inserted` acabou de ser colado e aprende as palavras corrigidas.
pub fn watch(shared: Shared, inserted: String) {
    std::thread::spawn(move || {
        let hwnd = context::foreground().hwnd;
        std::thread::sleep(FIRST_READ);
        let Some(before) = context::document(READ_TIMEOUT) else { return };
        let mut last = before.clone();
        let start = Instant::now();
        while start.elapsed() < WATCH_FOR {
            std::thread::sleep(POLL);
            if context::foreground().hwnd != hwnd {
                break;
            }
            match context::document(READ_TIMEOUT) {
                Some(d) => last = d,
                None => break,
            }
        }
        let found = corrections(&inserted, &before, &last);
        if found.is_empty() {
            return;
        }
        let added: Vec<String> = {
            let mut s = shared.settings.write();
            let mut added = Vec::new();
            for term in found {
                // Removidas pelo usuário (`dictionary_ignored`) não voltam.
                let known = s.dictionary.iter().chain(&s.dictionary_ignored);
                if !known.into_iter().any(|k| k.to_lowercase() == term.to_lowercase()) {
                    s.dictionary.push(term.clone());
                    added.push(term);
                }
            }
            if !added.is_empty() {
                s.save();
            }
            added
        };
        if !added.is_empty() {
            log::info!("{} palavra(s) aprendida(s) para o dicionário", added.len());
            shared.overlay.notice(&format!("Adicionado ao dicionário: {}", added.join(", ")));
            shared.repaint.request_repaint();
        }
    });
}

/// Termos corrigidos pelo usuário: compara o texto inserido com o campo logo depois de
/// colar (`before`) e com o campo no fim (`after`).
pub fn corrections(inserted: &str, before: &str, after: &str) -> Vec<String> {
    let ins: Vec<&str> = inserted.split_whitespace().collect();
    let b: Vec<&str> = before.split_whitespace().collect();
    let a: Vec<&str> = after.split_whitespace().collect();
    if ins.is_empty() || ins.len() > MAX_WORDS {
        return Vec::new();
    }
    // O campo precisa conter o ditado; senão não sabemos o que o usuário mudou.
    let Some(pos) = (0..=b.len().saturating_sub(ins.len())).rev().find(|&i| b.get(i..i + ins.len()) == Some(&ins[..]))
    else {
        return Vec::new();
    };
    // Janela do campo final onde o ditado deve estar (texto antes dele pode ter mudado).
    let common = b.iter().zip(&a).take_while(|(x, y)| x == y).count();
    let lo = pos.min(common);
    let hi = (pos + ins.len() + 60).min(a.len());
    let window = a.get(lo..hi).unwrap_or(&[]);

    let hunks = diff(&ins, window);
    let changed: usize = hunks.iter().map(|(old, _)| old.len()).sum();
    // Muita coisa mudou: foi reescrita, não correção de transcrição.
    if changed * 10 > ins.len() * 4 {
        return Vec::new();
    }
    let mut out: Vec<String> = Vec::new();
    for (old, new) in hunks {
        if old.is_empty() || new.is_empty() || old.len() > 3 || new.len() > 3 {
            continue;
        }
        let old = trim_punct(&old.join(" "));
        let new = trim_punct(&new.join(" "));
        if is_correction(&old, &new) && !out.contains(&new) {
            out.push(new);
        }
    }
    out
}

fn trim_punct(s: &str) -> String {
    s.trim_matches(|c: char| !c.is_alphanumeric()).to_string()
}

/// Uma troca por algo parecido (erro de transcrição), e não por outra palavra.
fn is_correction(old: &str, new: &str) -> bool {
    if new.chars().count() < 3 || !new.chars().any(char::is_alphabetic) || old == new {
        return false;
    }
    let (fo, fnew) = (fold(old), fold(new));
    if fo == fnew {
        // Só mudou caixa ou acento: vale quando virou nome próprio ("lívia" → "Lívia").
        return old == old.to_lowercase() && new != new.to_lowercase();
    }
    let longest = fo.chars().count().max(fnew.chars().count());
    levenshtein(&fo, &fnew) <= (longest * 45 / 100).max(1)
}

/// Minúsculas e sem acentos.
fn fold(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ã' | 'ä' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            'ñ' => 'n',
            c => c,
        })
        .collect()
}

fn levenshtein(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut cur = vec![i + 1; b.len() + 1];
        for (j, cb) in b.iter().enumerate() {
            cur[j + 1] = (prev[j] + usize::from(ca != *cb)).min(prev[j + 1] + 1).min(cur[j] + 1);
        }
        prev = cur;
    }
    prev[b.len()]
}

/// Diferença palavra a palavra (LCS): trechos (removidos, incluídos) entre palavras iguais.
fn diff<'a>(x: &[&'a str], y: &[&'a str]) -> Vec<(Vec<&'a str>, Vec<&'a str>)> {
    let (n, m) = (x.len(), y.len());
    let mut lcs = vec![vec![0u16; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[i][j] = if x[i] == y[j] { lcs[i + 1][j + 1] + 1 } else { lcs[i + 1][j].max(lcs[i][j + 1]) };
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut hunks = Vec::new();
    let (mut del, mut add) = (Vec::new(), Vec::new());
    while i < n || j < m {
        if i < n && j < m && x[i] == y[j] {
            if !del.is_empty() || !add.is_empty() {
                hunks.push((std::mem::take(&mut del), std::mem::take(&mut add)));
            }
            i += 1;
            j += 1;
        } else if j < m && (i == n || lcs[i][j + 1] >= lcs[i + 1][j]) {
            add.push(y[j]);
            j += 1;
        } else {
            del.push(x[i]);
            i += 1;
        }
    }
    // Texto digitado depois do ditado aparece como inclusão no fim: não é correção.
    if !del.is_empty() {
        hunks.push((del, add));
    }
    hunks
}

#[cfg(test)]
mod tests {
    use super::*;

    const DITADO: &str = "Preciso subir o cluster de cubernetes hoje e avisar a livia.";

    #[test]
    fn learns_misheard_words() {
        let before = format!("Oi time, {DITADO}");
        let after = "Oi time, Preciso subir o cluster de Kubernetes hoje e avisar a Lívia.";
        assert_eq!(corrections(DITADO, &before, after), ["Kubernetes", "Lívia"]);
    }

    #[test]
    fn ignores_rewrites_and_new_words() {
        let before = DITADO.to_string();
        // Troca de palavra (não parecida), pontuação e texto digitado depois.
        let after = "Preciso subir o cluster de cubernetes amanhã e avisar a livia! Abraços, Vitor";
        assert!(corrections(DITADO, &before, after).is_empty());
        // Reescrita total.
        assert!(corrections(DITADO, &before, "Vou adiar o deploy para segunda.").is_empty());
        // Campo não contém o ditado (outro campo em foco).
        assert!(corrections(DITADO, "outra coisa", "outra coisa mudada").is_empty());
        // Só acento em palavra comum.
        assert!(corrections("isso esta certo agora", "isso esta certo agora", "isso está certo agora").is_empty());
    }

    #[test]
    fn text_typed_before_dictation_is_fine() {
        let before = format!("Oi, {DITADO}");
        let after = "Bom dia pessoal! Oi, Preciso subir o cluster de Kubernetes hoje e avisar a livia.";
        assert_eq!(corrections(DITADO, &before, after), ["Kubernetes"]);
    }
}
