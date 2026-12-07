//! Встроенный математический калькулятор для PixelMascot.

#[derive(Debug, Clone)]
pub struct CalcHistoryEntry {
    pub expr: String,
    pub result: String,
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Num(f64),
    Ident(String),
    Plus,
    Minus,
    Mul,
    Div,
    Mod,
    Percent,
    Pow,
    LParen,
    RParen,
}

fn tokenize(input: &str) -> Result<Vec<Token>, String> {
    let normalized = input
        .replace(',', ".")
        .replace('×', "*")
        .replace('÷', "/")
        .replace('−', "-");

    let chars: Vec<char> = normalized.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0usize;

    while i < chars.len() {
        let ch = chars[i];
        if ch.is_whitespace() {
            i += 1;
            continue;
        }
        if ch.is_ascii_digit() || ch == '.' {
            let start = i;
            let mut dots = if ch == '.' { 1 } else { 0 };
            i += 1;
            while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
                if chars[i] == '.' {
                    dots += 1;
                    if dots > 1 {
                        return Err("Лишняя точка в числе".to_string());
                    }
                }
                i += 1;
            }
            let num_str: String = chars[start..i].iter().collect();
            let val: f64 = num_str
                .parse()
                .map_err(|_| format!("Некорректное число: {}", num_str))?;
            tokens.push(Token::Num(val));
            continue;
        }
        if ch.is_ascii_alphabetic() {
            let start = i;
            i += 1;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            let name: String = chars[start..i].iter().collect();
            tokens.push(Token::Ident(name.to_lowercase()));
            continue;
        }

        match ch {
            '+' => tokens.push(Token::Plus),
            '-' => tokens.push(Token::Minus),
            '*' => tokens.push(Token::Mul),
            '/' => tokens.push(Token::Div),
            '^' => tokens.push(Token::Pow),
            '(' => tokens.push(Token::LParen),
            ')' => tokens.push(Token::RParen),
            '%' => {
                // Смотрим вперёд: если дальше идёт число, идентификатор или '(', это остаток от деления;
                // иначе — постфиксный процент (/ 100).
                let mut k = i + 1;
                while k < chars.len() && chars[k].is_whitespace() {
                    k += 1;
                }
                let is_mod = k < chars.len()
                    && (chars[k].is_ascii_digit()
                        || chars[k] == '.'
                        || chars[k] == '('
                        || chars[k].is_ascii_alphabetic());
                if is_mod {
                    tokens.push(Token::Mod);
                } else {
                    tokens.push(Token::Percent);
                }
            }
            _ => return Err(format!("Неизвестный символ: '{}'", ch)),
        }
        i += 1;
    }

    Ok(tokens)
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<Token> {
        if self.pos < self.tokens.len() {
            let t = self.tokens[self.pos].clone();
            self.pos += 1;
            Some(t)
        } else {
            None
        }
    }

    fn parse_expr(&mut self) -> Result<f64, String> {
        let mut left = self.parse_term()?;
        while let Some(tok) = self.peek() {
            match tok {
                Token::Plus => {
                    self.next();
                    let right = self.parse_term()?;
                    left += right;
                }
                Token::Minus => {
                    self.next();
                    let right = self.parse_term()?;
                    left -= right;
                }
                _ => break,
            }
        }
        Ok(left)
    }

    fn parse_term(&mut self) -> Result<f64, String> {
        let mut left = self.parse_power()?;
        while let Some(tok) = self.peek() {
            match tok {
                Token::Mul => {
                    self.next();
                    let right = self.parse_power()?;
                    left *= right;
                }
                Token::Div => {
                    self.next();
                    let right = self.parse_power()?;
                    if right.abs() < 1e-15 {
                        return Err("Деление на ноль невозможно".to_string());
                    }
                    left /= right;
                }
                Token::Mod => {
                    self.next();
                    let right = self.parse_power()?;
                    if right.abs() < 1e-15 {
                        return Err("Деление по модулю на ноль невозможно".to_string());
                    }
                    left %= right;
                }
                _ => break,
            }
        }
        Ok(left)
    }

    fn parse_power(&mut self) -> Result<f64, String> {
        let base = self.parse_unary()?;
        if matches!(self.peek(), Some(Token::Pow)) {
            self.next();
            let exp = self.parse_power()?;
            return Ok(base.powf(exp));
        }
        Ok(base)
    }

    fn parse_unary(&mut self) -> Result<f64, String> {
        match self.peek() {
            Some(Token::Plus) => {
                self.next();
                self.parse_unary()
            }
            Some(Token::Minus) => {
                self.next();
                Ok(-self.parse_unary()?)
            }
            _ => self.parse_postfix(),
        }
    }

    fn parse_postfix(&mut self) -> Result<f64, String> {
        let mut val = self.parse_primary()?;
        while matches!(self.peek(), Some(Token::Percent)) {
            self.next();
            val /= 100.0;
        }
        Ok(val)
    }

    fn parse_primary(&mut self) -> Result<f64, String> {
        let Some(tok) = self.next() else {
            return Err("Неожиданный конец выражения".to_string());
        };
        match tok {
            Token::Num(n) => Ok(n),
            Token::LParen => {
                let v = self.parse_expr()?;
                match self.next() {
                    Some(Token::RParen) => Ok(v),
                    _ => Err("Не хватает закрывающей скобки ')'".to_string()),
                }
            }
            Token::Ident(name) => {
                if matches!(self.peek(), Some(Token::LParen)) {
                    self.next();
                    let arg = self.parse_expr()?;
                    match self.next() {
                        Some(Token::RParen) => {}
                        _ => return Err("Не хватает закрывающей скобки ')' после функции".to_string()),
                    }
                    match name.as_str() {
                        "sqrt" => {
                            if arg < 0.0 {
                                Err("Корень из отрицательного числа".to_string())
                            } else {
                                Ok(arg.sqrt())
                            }
                        }
                        "abs" => Ok(arg.abs()),
                        "sin" => Ok(arg.to_radians().sin()),
                        "cos" => Ok(arg.to_radians().cos()),
                        "tan" | "tg" => Ok(arg.to_radians().tan()),
                        "ln" => {
                            if arg <= 0.0 {
                                Err("Логарифм определён только для > 0".to_string())
                            } else {
                                Ok(arg.ln())
                            }
                        }
                        "log" | "lg" => {
                            if arg <= 0.0 {
                                Err("Логарифм определён только для > 0".to_string())
                            } else {
                                Ok(arg.log10())
                            }
                        }
                        "round" => Ok(arg.round()),
                        "floor" => Ok(arg.floor()),
                        "ceil" => Ok(arg.ceil()),
                        _ => Err(format!("Неизвестная функция: {}", name)),
                    }
                } else {
                    match name.as_str() {
                        "pi" => Ok(std::f64::consts::PI),
                        "e" => Ok(std::f64::consts::E),
                        _ => Err(format!("Неизвестная константа: {}", name)),
                    }
                }
            }
            _ => Err("Ожидалось число или выражение".to_string()),
        }
    }
}

pub fn evaluate_expression(input: &str) -> Result<f64, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("Введите выражение".to_string());
    }
    let tokens = tokenize(trimmed)?;
    if tokens.is_empty() {
        return Err("Введите выражение".to_string());
    }
    let mut parser = Parser { tokens, pos: 0 };
    let val = parser.parse_expr()?;
    if parser.pos < parser.tokens.len() {
        return Err("Лишние символы в конце выражения".to_string());
    }
    if !val.is_finite() {
        return Err("Результат выходит за пределы числа".to_string());
    }
    Ok(val)
}

pub fn format_number(val: f64) -> String {
    if !val.is_finite() {
        return "Ошибка".to_string();
    }
    let cleaned = if val.abs() < 1e-12 { 0.0 } else { val };
    let rounded = (cleaned * 1e10).round() / 1e10;
    if rounded.fract().abs() < 1e-10 {
        format!("{:.0}", rounded)
    } else {
        let s = format!("{:.10}", rounded);
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}
