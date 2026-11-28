use crate::modules::hub::clipboard::write_text_to_clipboard;

#[derive(Debug, Clone)]
pub struct CalcHistoryItem {
    pub expr: String,
    pub result: String,
}

#[derive(Debug, Clone, Default)]
pub struct CalculatorState {
    pub expr: String,
    pub result: String,
    pub error: Option<String>,
    pub scientific: bool,
    pub history: Vec<CalcHistoryItem>,
}

impl CalculatorState {
    pub fn push_token(&mut self, tok: &str) {
        self.error = None;
        match tok {
            "C" => {
                self.expr.clear();
                self.result.clear();
            }
            "DEL" => {
                self.expr.pop();
                self.preview_eval();
            }
            "=" => {
                self.commit_eval();
            }
            _ => {
                if self.expr.len() < 96 {
                    self.expr.push_str(tok);
                    self.preview_eval();
                }
            }
        }
    }

    pub fn push_char(&mut self, ch: char) {
        match ch {
            '0'..='9' | '.' | '+' | '-' | '*' | '/' | '%' | '^' | '(' | ')' | 'a'..='z' | 'A'..='Z' | ' ' => {
                if self.expr.len() < 96 {
                    self.expr.push(ch);
                    self.preview_eval();
                }
            }
            '=' | '\r' | '\n' => self.commit_eval(),
            _ => {}
        }
    }

    pub fn preview_eval(&mut self) {
        if self.expr.trim().is_empty() {
            self.result.clear();
            self.error = None;
            return;
        }
        match eval_math(&self.expr) {
            Ok(v) => {
                self.result = format_number(v);
                self.error = None;
            }
            Err(_) => {
                self.error = None;
            }
        }
    }

    pub fn commit_eval(&mut self) {
        let trimmed = self.expr.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        match eval_math(&trimmed) {
            Ok(v) => {
                let res_str = format_number(v);
                self.result = res_str.clone();
                self.error = None;
                self.history.insert(
                    0,
                    CalcHistoryItem {
                        expr: trimmed,
                        result: res_str,
                    },
                );
                if self.history.len() > 14 {
                    self.history.pop();
                }
            }
            Err(e) => {
                self.error = Some(e.to_string());
            }
        }
    }

    pub fn copy_result(&self) -> bool {
        let target = if !self.result.is_empty() {
            &self.result
        } else {
            &self.expr
        };
        !target.is_empty() && write_text_to_clipboard(target)
    }
}

pub fn format_number(v: f64) -> String {
    if !v.is_finite() {
        return "Undefined".to_string();
    }
    if (v.fract()).abs() < 1e-10 && v.abs() < 1e14 {
        format!("{:.0}", v)
    } else {
        let s = format!("{:.8}", v);
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

/// Safe recursive-descent math evaluator (zero arbitrary code execution).
pub fn eval_math(input: &str) -> Result<f64, &'static str> {
    let tokens = tokenize(input)?;
    if tokens.is_empty() {
        return Err("Empty expression");
    }
    let mut p = Parser { toks: &tokens, pos: 0 };
    let val = p.parse_expr()?;
    if p.pos != p.toks.len() {
        return Err("Unexpected token");
    }
    if !val.is_finite() {
        return Err("Math error");
    }
    Ok(val)
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(f64),
    Ident(String),
    Op(char),
    LParen,
    RParen,
}

fn tokenize(s: &str) -> Result<Vec<Tok>, &'static str> {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    let mut out = Vec::new();
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b.is_ascii_digit() || b == b'.' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            let n: f64 = s[start..i].parse().map_err(|_| "Invalid number")?;
            out.push(Tok::Num(n));
            continue;
        }
        if b.is_ascii_alphabetic() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                i += 1;
            }
            out.push(Tok::Ident(s[start..i].to_ascii_lowercase()));
            continue;
        }
        match b {
            b'(' => out.push(Tok::LParen),
            b')' => out.push(Tok::RParen),
            b'+' | b'-' | b'*' | b'/' | b'%' | b'^' => out.push(Tok::Op(b as char)),
            _ => return Err("Invalid character"),
        }
        i += 1;
    }
    Ok(out)
}

struct Parser<'a> {
    toks: &'a [Tok],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }

    fn next(&mut self) -> Option<Tok> {
        let t = self.toks.get(self.pos).cloned();
        if t.is_some() {
            self.pos += 1;
        }
        t
    }

    fn parse_expr(&mut self) -> Result<f64, &'static str> {
        let mut left = self.parse_term()?;
        while let Some(Tok::Op(op @ ('+' | '-'))) = self.peek().cloned() {
            self.next();
            let right = self.parse_term()?;
            left = if op == '+' { left + right } else { left - right };
        }
        Ok(left)
    }

    fn parse_term(&mut self) -> Result<f64, &'static str> {
        let mut left = self.parse_power()?;
        while let Some(Tok::Op(op @ ('*' | '/' | '%'))) = self.peek().cloned() {
            self.next();
            let right = self.parse_power()?;
            if (op == '/' || op == '%') && right == 0.0 {
                return Err("Divide by zero");
            }
            left = match op {
                '*' => left * right,
                '/' => left / right,
                '%' => left % right,
                _ => left,
            };
        }
        Ok(left)
    }

    fn parse_power(&mut self) -> Result<f64, &'static str> {
        let base = self.parse_unary()?;
        if let Some(Tok::Op('^')) = self.peek() {
            self.next();
            let exp = self.parse_power()?;
            Ok(base.powf(exp))
        } else {
            Ok(base)
        }
    }

    fn parse_unary(&mut self) -> Result<f64, &'static str> {
        match self.peek().cloned() {
            Some(Tok::Op('-')) => {
                self.next();
                Ok(-self.parse_unary()?)
            }
            Some(Tok::Op('+')) => {
                self.next();
                self.parse_unary()
            }
            _ => self.parse_primary(),
        }
    }

    fn parse_primary(&mut self) -> Result<f64, &'static str> {
        match self.next() {
            Some(Tok::Num(n)) => Ok(n),
            Some(Tok::LParen) => {
                let v = self.parse_expr()?;
                match self.next() {
                    Some(Tok::RParen) => Ok(v),
                    _ => Err("Missing ')'"),
                }
            }
            Some(Tok::Ident(name)) => match name.as_str() {
                "pi" => Ok(std::f64::consts::PI),
                "e" => Ok(std::f64::consts::E),
                fn_name => {
                    if self.next() != Some(Tok::LParen) {
                        return Err("Expected '('");
                    }
                    let arg = self.parse_expr()?;
                    if self.next() != Some(Tok::RParen) {
                        return Err("Missing ')'");
                    }
                    match fn_name {
                        "sqrt" => {
                            if arg < 0.0 { Err("Domain error") } else { Ok(arg.sqrt()) }
                        }
                        "abs" => Ok(arg.abs()),
                        "sin" => Ok(arg.to_radians().sin()),
                        "cos" => Ok(arg.to_radians().cos()),
                        "tan" => Ok(arg.to_radians().tan()),
                        "ln" => {
                            if arg <= 0.0 { Err("Domain error") } else { Ok(arg.ln()) }
                        }
                        "log" => {
                            if arg <= 0.0 { Err("Domain error") } else { Ok(arg.log10()) }
                        }
                        _ => Err("Unknown function"),
                    }
                }
            },
            _ => Err("Syntax error"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calculator_safe_math_and_history() {
        assert!((eval_math("2 + 3 * 4").unwrap() - 14.0).abs() < 1e-9);
        assert!((eval_math("sqrt(81) + 2^3").unwrap() - 17.0).abs() < 1e-9);
        assert!((eval_math("sin(30) * 2").unwrap() - 1.0).abs() < 1e-6);
        assert!(eval_math("5 / 0").is_err());

        let mut c = CalculatorState::default();
        c.push_token("12*4");
        c.commit_eval();
        assert_eq!(c.result, "48");
        assert_eq!(c.history.len(), 1);
    }
}
