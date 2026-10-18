//! Ajustes determinísticos em volta do modelo de linguagem:
//! `tidy_raw` limpa a transcrição antes (sons esticados, interjeições de hesitação) e
//! `polish` garante o acabamento depois (maiúscula no início das frases, ponto final, sem ";").
//! Modelos locais pequenos às vezes esquecem essas regras; aqui elas nunca falham.

use crate::context::AppContext;
use crate::settings::Style;

/// Interjeições que nunca carregam conteúdo (comparadas já sem pontuação e em minúsculas).
const FILLERS: &[&str] = &[
    "hum", "hm", "hmm", "humm", "ahn", "ãh", "ãhn", "ã", "éé", "eh", "éh", "uh", "uhm", "uhn", "ehm", "erm", "aa", "ee",
];

/// Abreviações comuns após as quais um ponto não encerra a frase.
const ABBREVIATIONS: &[&str] = &["etc", "sr", "sra", "srta", "dr", "dra", "prof", "ex", "vs", "obs", "p", "pág", "nº", "tel"];

/// Expressões de autocorreção (comparadas em minúsculas, entre espaços, sem pontuação).
const CORRECTION_CUES: &[&str] = &[
    "quer dizer", "na verdade", "melhor dizendo", "ou melhor", "aliás", "digo", "corrigindo", "errei",
    "não não", "não pera", "pera", "peraí", "espera", "opa", "foi mal", "desculpa",
    "scratch that", "i mean", "actually", "no wait", "wait", "sorry", "or rather",
    "o sea", "mejor dicho", "perdón", "en realidad",
];

/// Enumerações que viram listas.
const LIST_CUES: &[&str] = &["primeiro", "segundo", "terceiro", "em primeiro lugar", "item", "tópico", "first", "second", "third"];

fn padded_words(text: &str, max_words: usize) -> String {
    let norm: String =
        text.to_lowercase().chars().map(|c| if c.is_alphanumeric() || c == '-' { c } else { ' ' }).collect();
    format!(" {} ", norm.split_whitespace().take(max_words).collect::<Vec<_>>().join(" "))
}

fn has_cue(padded: &str, cues: &[&str]) -> bool {
    cues.iter().any(|cue| padded.contains(&format!(" {cue} ")))
}

/// O ditado precisa do raciocínio do modelo local? Frases simples só precisam de
/// pontuação e limpeza, que o modelo faz bem sem pensar (e 10 vezes mais rápido).
pub fn needs_reasoning(raw: &str) -> bool {
    let p = padded_words(raw, usize::MAX);
    has_cue(&p, CORRECTION_CUES) || has_cue(&p, LIST_CUES)
}

/// O trecho começa corrigindo o anterior ("não, quer dizer…")? Então os dois precisam
/// ser formatados juntos.
pub fn starts_with_correction(text: &str) -> bool {
    let p = padded_words(text, 5);
    p.starts_with(" não ") || p.starts_with(" no ") || has_cue(&p, CORRECTION_CUES)
}

/// Acima disso o raciocínio curto do modelo local não dá conta e acaba vazando para o texto.
pub const REASONING_MAX_WORDS: usize = 80;

/// A saída do modelo parece quebrada? Modelos pequenos às vezes esgotam o raciocínio e
/// escrevem anotações ("**Original:**", tópicos) ou devolvem só parte do ditado.
pub fn looks_broken(raw: &str, out: &str) -> bool {
    let notes = ["Original:", "Cleaning:", "Corrected:", "Draft:", "Rascunho:", "Texto corrigido:"];
    let leaked = (out.contains("**") && !raw.contains("**"))
        || out.lines().any(|l| l.trim_start().starts_with("*   ") || l.trim_start().starts_with("* *"))
        || notes.iter().any(|m| out.contains(m) && !raw.contains(m));
    if leaked {
        return true;
    }
    let (r, o) = (raw.split_whitespace().count(), out.split_whitespace().count());
    // A limpeza remove vícios e autocorreções, mas não metade de um ditado longo.
    r >= 15 && (o * 2 < r || o * 5 > r * 8)
}

/// Limpa a transcrição bruta antes de enviá-la ao modelo.
pub fn tidy_raw(raw: &str) -> String {
    let collapsed = collapse_stretched(raw);
    let mut out: Vec<&str> = Vec::new();
    for word in collapsed.split(' ') {
        let core: String = word
            .trim_matches(|c: char| !c.is_alphanumeric())
            .to_lowercase();
        let hesitation = FILLERS.contains(&core.as_str())
            || (core == "é" && (word.ends_with("...") || word.ends_with('…')));
        if hesitation {
            // Preserva quebras de linha coladas à palavra removida.
            if word.contains('\n') {
                out.push("\n");
            }
            continue;
        }
        out.push(word);
    }
    let joined = out.join(" ");
    let mut s = joined.split(' ').filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
    for (from, to) in [(" ,", ","), (" .", "."), (" ?", "?"), (",,", ","), (", ,", ","), (" \n", "\n"), ("\n ", "\n")] {
        while s.contains(from) {
            s = s.replace(from, to);
        }
    }
    s.trim_start_matches([',', ' ']).trim().to_string()
}

/// "nééé" → "né", "issooo" → "isso", "porrrra" → "porra". Mantém "www" e números.
fn collapse_stretched(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let mut j = i;
        while j < chars.len() && chars[j].to_lowercase().eq(c.to_lowercase()) {
            j += 1;
        }
        let run = j - i;
        let keep = if run >= 3 && c.is_alphabetic() && !matches!(c, 'w' | 'W') {
            if matches!(c, 'r' | 's' | 'R' | 'S') { 2 } else { 1 }
        } else {
            run
        };
        out.extend(&chars[i..i + keep]);
        i = j;
    }
    out
}

/// Acabamento do texto final. `raw` é a transcrição original (para saber se o usuário
/// pediu "ponto e vírgula"); `final_period` vale para ditado, não para o modo comando.
pub fn polish(text: &str, raw: &str, ctx: &AppContext, style: Style, final_period: bool) -> String {
    let mut s = text.trim().to_string();
    if s.is_empty() || style == Style::Technical || looks_like_code(&s) {
        return s;
    }
    let raw_l = raw.to_lowercase();
    let asked_semicolon = raw_l.contains("ponto e vírgula") || raw_l.contains("ponto-e-vírgula") || raw_l.contains("semicolon");
    if !asked_semicolon && !raw.contains(';') {
        s = s.replace("; ", ". ").replace(";\n", ".\n");
        if s.ends_with(';') {
            s.pop();
            s.push('.');
        }
    }
    if style == Style::VeryCasual {
        return s;
    }
    s = capitalize_sentences(&s, starts_sentence(&ctx.before));
    if final_period && needs_final_period(&s, &ctx.after) {
        s.push('.');
    }
    s
}

fn looks_like_code(s: &str) -> bool {
    s.contains("```") || s.contains('{') || s.contains("=>") || s.contains("();")
}

/// O texto inserido começa uma frase nova?
fn starts_sentence(before: &str) -> bool {
    let b = before.trim_end_matches([' ', '\t']);
    match b.chars().next_back() {
        None => true,
        Some(c) => matches!(c, '.' | '!' | '?' | '\n' | '…') && !ends_with_abbreviation(b),
    }
}

fn ends_with_abbreviation(s: &str) -> bool {
    let Some(stripped) = s.strip_suffix('.') else { return false };
    if stripped.ends_with('.') {
        return false; // reticências contam como fim de frase
    }
    let word: String = stripped
        .chars()
        .rev()
        .take_while(|c| c.is_alphanumeric() || *c == '.')
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let w = word.to_lowercase();
    w.contains('.') || ABBREVIATIONS.contains(&w.as_str())
}

/// Maiúscula no início do texto (se começar frase) e depois de ". ", "! ", "? " e quebras de linha.
fn capitalize_sentences(s: &str, at_start: bool) -> String {
    let mut out = String::with_capacity(s.len());
    let mut pending = at_start;
    let mut word_start = true;
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if pending && word_start && c.is_alphabetic() {
            let word: String = chars[i..].iter().take_while(|c| !c.is_whitespace()).collect();
            if c.is_lowercase() && plain_word(&word) {
                out.extend(c.to_uppercase());
            } else {
                out.push(c);
            }
            pending = false;
            word_start = false;
            i += 1;
            continue;
        }
        if c.is_alphanumeric() {
            // Item de lista ("1. pão") ou palavra comum: a frase já começou.
            let item_number = c.is_ascii_digit() && chars[i..].iter().take_while(|c| c.is_ascii_digit()).count() <= 3 && {
                let n = chars[i..].iter().take_while(|c| c.is_ascii_digit()).count();
                matches!(chars.get(i + n), Some('.') | Some(')')) && matches!(chars.get(i + n + 1), Some(' '))
            };
            if !item_number {
                pending = false;
            }
        }
        out.push(c);
        word_start = c.is_whitespace() || matches!(c, '"' | '“' | '(' | '-' | '•' | '*');
        if c == '\n' {
            pending = true;
        } else if matches!(c, '.' | '!' | '?' | '…') && chars.get(i + 1).is_some_and(|n| n.is_whitespace()) {
            let so_far: String = out.clone();
            let ellipsis = c == '.' && so_far.ends_with("..") || c == '…';
            if !ellipsis && !(c == '.' && ends_with_abbreviation(&so_far)) {
                pending = true;
            }
        }
        i += 1;
    }
    out
}

/// Palavras que não devem ganhar maiúscula: e-mails, URLs, caminhos, "iPhone", "eBay"...
fn plain_word(word: &str) -> bool {
    let core = word.trim_end_matches(|c: char| !c.is_alphanumeric());
    !core.chars().skip(1).any(char::is_uppercase)
        && !core.contains(['@', '/', '\\', '_', '.', ':'])
        && !core.chars().any(|c| c.is_ascii_digit())
}

fn needs_final_period(s: &str, after: &str) -> bool {
    let last = s.chars().next_back().unwrap_or('.');
    if !last.is_alphanumeric() && !matches!(last, '"' | '”' | '\'' | ')') {
        return false;
    }
    if matches!(last, '"' | '”' | '\'' | ')') {
        let inner = s.trim_end_matches(['"', '”', '\'', ')']);
        if inner.ends_with(['.', '!', '?', '…']) {
            return false;
        }
    }
    // Inserido no meio de uma frase existente: o texto seguinte continua a frase.
    let next = after.chars().find(|c| *c != ' ' && *c != '\t');
    if after.starts_with(|c: char| c.is_alphanumeric()) || next.is_some_and(|c| c.is_lowercase() || ",.;:!?".contains(c)) {
        return false;
    }
    let last_line = s.lines().next_back().unwrap_or("").trim_start();
    let list_item = last_line.starts_with(['-', '•', '*'])
        || last_line
            .split_once(['.', ')'])
            .is_some_and(|(n, _)| !n.is_empty() && n.len() <= 3 && n.chars().all(|c| c.is_ascii_digit()));
    let last_word = s.split_whitespace().next_back().unwrap_or("");
    let link = last_word.contains(['@', '/', '\\']) || last_word.contains("://") || last_word.contains(".com");
    !list_item && !link
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(before: &str, after: &str) -> AppContext {
        AppContext { before: before.into(), after: after.into(), ..Default::default() }
    }

    #[test]
    fn tidy_removes_hesitations_and_stretching() {
        assert_eq!(tidy_raw("hum, então nééé eu acho... é... que sim"), "então né eu acho... que sim");
        assert_eq!(tidy_raw("issooo mesmo, ãh, porrrra"), "isso mesmo, porra");
        assert_eq!(tidy_raw("acesse www.site.com"), "acesse www.site.com");
        assert_eq!(tidy_raw("é muito bom"), "é muito bom");
        assert_eq!(tidy_raw("um dois três"), "um dois três");
    }

    #[test]
    fn polish_capitalizes_and_ends_sentences() {
        let c = ctx("", "");
        assert_eq!(
            polish("mano, funciona bem demais. se quiser, te passo", "", &c, Style::Casual, true),
            "Mano, funciona bem demais. Se quiser, te passo."
        );
        assert_eq!(polish("tudo certo? vamos lá", "", &c, Style::Default, true), "Tudo certo? Vamos lá.");
        assert_eq!(polish("  eu estava testando", "", &c, Style::Casual, true), "Eu estava testando.");
    }

    #[test]
    fn polish_replaces_semicolons_unless_dictated() {
        let c = ctx("", "");
        assert_eq!(polish("botou um ponto e vírgula; não faz sentido;", "", &c, Style::Default, true), "Botou um ponto e vírgula. Não faz sentido.");
        assert_eq!(polish("a; b", "a ponto e vírgula b", &c, Style::Default, true), "A; b.");
    }

    #[test]
    fn polish_respects_context_and_special_words() {
        // Continuação de uma frase já escrita: sem maiúscula.
        assert_eq!(polish("e depois saímos", "", &ctx("Fomos ao cinema", ""), Style::Default, true), "e depois saímos.");
        // Inserido antes de texto que continua a frase: sem ponto final.
        assert_eq!(polish("muito", "", &ctx("Gostei ", " do filme."), Style::Default, true), "muito");
        assert_eq!(polish("meu e-mail é a@b.com", "", &ctx("", ""), Style::Default, true), "Meu e-mail é a@b.com");
        assert_eq!(polish("veja. iPhone novo", "", &ctx("", ""), Style::Default, true), "Veja. iPhone novo.");
        assert_eq!(polish("compre pão, leite etc. e volte", "", &ctx("", ""), Style::Default, true), "Compre pão, leite etc. e volte.");
        assert_eq!(polish("então... talvez", "", &ctx("", ""), Style::Default, true), "Então... talvez.");
        assert_eq!(polish("Lista:\n1. Pão\n2. leite", "", &ctx("", ""), Style::Default, true), "Lista:\n1. Pão\n2. Leite");
        assert_eq!(polish("git status", "", &ctx("", ""), Style::Technical, true), "git status");
        assert_eq!(polish("ok tá; valeu", "", &ctx("", ""), Style::VeryCasual, true), "ok tá. valeu");
        assert_eq!(polish("Pronto, tudo certo", "", &ctx("", ""), Style::Default, false), "Pronto, tudo certo");
    }

    #[test]
    fn reasoning_only_for_corrections_and_lists() {
        assert!(needs_reasoning("a gente se fala amanhã não quer dizer depois de amanhã"));
        assert!(needs_reasoning("colocar a chave da API na verdade né"));
        assert!(needs_reasoning("preciso de três coisas primeiro pão segundo leite"));
        assert!(needs_reasoning("Send it Monday, I mean Tuesday."));
        assert!(!needs_reasoning("Estou testando o meu modelo local para transcrever e corrigir texto"));
        assert!(!needs_reasoning("mano, absurdo demais, isso aqui tá funcionando muito bem"));
        assert!(!needs_reasoning("o segundo-sargento chegou")); // palavra composta não é enumeração
    }

    #[test]
    fn broken_outputs() {
        let raw = "bom dia urso como é que você tá mano eu tô fazendo essa mensagem pra tu utilizando um software que eu fiz ontem basicamente";
        assert!(looks_broken(raw, "Bom dia, Urso, como é que você tá, mano?"));
        assert!(looks_broken(raw, "**Original:** Bom dia, Urso, como é que você tá, mano? Eu tô fazendo essa mensagem pra tu utilizando um software."));
        assert!(looks_broken(raw, "Bom dia.\n    *   *Cleaning:* \"Bom dia\""));
        assert!(!looks_broken(
            raw,
            "Bom dia, Urso, como é que você tá, mano? Eu tô fazendo essa mensagem pra tu utilizando um software que eu fiz ontem."
        ));
        assert!(!looks_broken("amanhã não quer dizer sexta", "Sexta."));
        assert!(!looks_broken("lista de compras pão leite", "Lista de compras:\n- pão\n- leite"));
    }

    #[test]
    fn corrections_at_chunk_start() {
        assert!(starts_with_correction("Não, quer dizer, sexta."));
        assert!(starts_with_correction("na verdade é amanhã"));
        assert!(starts_with_correction("Opa, errei, é o segundo"));
        assert!(!starts_with_correction("Então a gente se encontra lá, na verdade, depois das três horas da tarde"));
        assert!(!starts_with_correction("E também quero falar do projeto"));
    }
}
