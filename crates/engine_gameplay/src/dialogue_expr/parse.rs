use std::{iter::Peekable, vec::IntoIter};

use crate::{
    JournalStatus,
    facts_catalog::{identifier_rest, identifier_start},
};

use super::{
    Assign, Boolean, Compare, Effect, Expr, ExpressionError, Fact, Lookup, Mutation, Node,
};

// Expressions are single authored fields, not scripts. A token budget also
// bounds AST recursion (and prevents extreme parentheses/prefix recursion).
const MAX_TOKENS: usize = 512;

#[derive(Debug, PartialEq)]
enum Token<'a> {
    Name(&'a str),
    Number(f64),
    Text(String),
    Open,
    Close,
    Dot,
    Comma,
    Compare(Compare),
    Assign(Assign),
}

#[derive(Debug)]
struct Spanned<'a> {
    token: Token<'a>,
    start: usize,
}

pub(super) fn expression(source: &str) -> Result<Expr, ExpressionError> {
    let mut parse = Parser::new(source)?;
    let node = parse.or()?;
    parse.end()?;
    Ok(Expr(node))
}

pub(super) fn effect(source: &str) -> Result<Effect, ExpressionError> {
    let mut parse = Parser::new(source)?;
    let offset = parse.offset();
    let mutation = match parse.next() {
        Some(Token::Name("close")) => Mutation::Close(parse.call_argument()?),
        Some(Token::Name("event")) => {
            let argument = parse.call_argument()?;
            if argument.is_empty() {
                return Err(ExpressionError::syntax(
                    offset,
                    "event name cannot be empty",
                ));
            }
            Mutation::Event(argument)
        }
        Some(Token::Name("journal")) => {
            let (group, key) = parse.call_pair()?;
            if key.trim().is_empty() || key.chars().any(char::is_control) {
                return Err(ExpressionError::syntax(
                    offset,
                    "journal entry needs a localization key",
                ));
            }
            Mutation::JournalAdd(group, key)
        }
        Some(Token::Name("journal_status")) => {
            let (group, status) = parse.call_pair()?;
            let status = JournalStatus::parse(&status)
                .ok_or(ExpressionError::InvalidJournalStatus(status))?;
            Mutation::JournalStatus(group, status)
        }
        Some(Token::Name(name @ ("give_item" | "take_item"))) => {
            parse.expect(Token::Open, "expected '('")?;
            let id = parse.string_argument()?;
            parse.expect(Token::Comma, "expected ',' between item ID and count")?;
            let amount = Expr(parse.or()?);
            parse.expect(Token::Close, "expected ')' after item count")?;
            if name == "give_item" {
                Mutation::GiveItem(id, amount)
            } else {
                Mutation::TakeItem(id, amount)
            }
        }
        Some(Token::Name(name @ ("fact" | "mem"))) => {
            let target = parse.lookup(name)?;
            let offset = parse.offset();
            let Some(Token::Assign(assign)) = parse.next() else {
                return Err(ExpressionError::syntax(
                    offset,
                    "expected '=', '+=' or '-='",
                ));
            };
            Mutation::Assign(target, assign, Expr(parse.or()?))
        }
        _ => {
            return Err(ExpressionError::syntax(
                offset,
                "expected fact, mem, close, event, journal, journal_status, give_item, or take_item",
            ));
        }
    };
    parse.end()?;
    Ok(Effect(mutation))
}

struct Parser<'a> {
    tokens: Peekable<IntoIter<Spanned<'a>>>,
    end: usize,
}

impl<'a> Parser<'a> {
    fn new(source: &'a str) -> Result<Self, ExpressionError> {
        Ok(Self {
            tokens: lex(source)?.into_iter().peekable(),
            end: source.len(),
        })
    }

    fn offset(&mut self) -> usize {
        self.tokens.peek().map_or(self.end, |token| token.start)
    }

    fn next(&mut self) -> Option<Token<'a>> {
        self.tokens.next().map(|token| token.token)
    }

    fn take(&mut self, token: Token<'_>) -> bool {
        if self
            .tokens
            .peek()
            .is_some_and(|lookahead| lookahead.token == token)
        {
            self.tokens.next();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, token: Token<'_>, message: &'static str) -> Result<(), ExpressionError> {
        if self.take(token) {
            Ok(())
        } else {
            Err(ExpressionError::syntax(self.offset(), message))
        }
    }

    fn end(&mut self) -> Result<(), ExpressionError> {
        if self.tokens.peek().is_some() {
            Err(ExpressionError::syntax(
                self.offset(),
                "unexpected text after expression",
            ))
        } else {
            Ok(())
        }
    }

    fn or(&mut self) -> Result<Node, ExpressionError> {
        let mut left = self.and()?;
        while self.take(Token::Name("or")) {
            left = Node::Boolean(Boolean::Or, Box::new(left), Box::new(self.and()?));
        }
        Ok(left)
    }

    fn and(&mut self) -> Result<Node, ExpressionError> {
        let mut left = self.not()?;
        while self.take(Token::Name("and")) {
            left = Node::Boolean(Boolean::And, Box::new(left), Box::new(self.not()?));
        }
        Ok(left)
    }

    fn not(&mut self) -> Result<Node, ExpressionError> {
        if self.take(Token::Name("not")) {
            Ok(Node::Not(Box::new(self.not()?)))
        } else {
            self.compare()
        }
    }

    fn compare(&mut self) -> Result<Node, ExpressionError> {
        let left = self.value()?;
        if let Some(Spanned {
            token: Token::Compare(op),
            ..
        }) = self.tokens.peek()
        {
            let op = *op;
            self.tokens.next();
            Ok(Node::Compare(op, Box::new(left), Box::new(self.value()?)))
        } else {
            Ok(left)
        }
    }

    fn value(&mut self) -> Result<Node, ExpressionError> {
        let offset = self.offset();
        let node = match self.next() {
            Some(Token::Number(value)) => Node::Literal(Fact::Number(value)),
            Some(Token::Text(value)) => Node::Literal(Fact::String(value)),
            Some(Token::Name("true")) => Node::Literal(Fact::Bool(true)),
            Some(Token::Name("false")) => Node::Literal(Fact::Bool(false)),
            Some(Token::Name(
                name @ ("fact" | "item" | "equipped" | "visits" | "speaker" | "mem"),
            )) => Node::Lookup(self.lookup(name)?),
            Some(Token::Open) => {
                let node = self.or()?;
                self.expect(Token::Close, "expected ')' after expression")?;
                node
            }
            _ => {
                return Err(ExpressionError::syntax(
                    offset,
                    "expected a literal, reference, or '('",
                ));
            }
        };
        Ok(node)
    }

    fn lookup(&mut self, name: &str) -> Result<Lookup, ExpressionError> {
        if name == "fact" {
            return Ok(Lookup::Fact(self.call_argument()?));
        }
        if name == "item" {
            return Ok(Lookup::Item(self.call_argument()?));
        }
        if name == "equipped" {
            return Ok(Lookup::Equipped(self.call_argument()?));
        }
        if name == "visits" {
            return Ok(Lookup::Visits(self.call_argument()?));
        }
        self.expect(Token::Dot, "expected '.' before a property name")?;
        let offset = self.offset();
        let Some(Token::Name(property)) = self.next() else {
            return Err(ExpressionError::syntax(offset, "expected a property name"));
        };
        Ok(if name == "mem" {
            Lookup::Memory(property.into())
        } else {
            Lookup::Speaker(property.into())
        })
    }

    fn call_argument(&mut self) -> Result<String, ExpressionError> {
        self.expect(Token::Open, "expected '('")?;
        let text = self.string_argument()?;
        self.expect(Token::Close, "expected ')' after the string argument")?;
        Ok(text)
    }

    fn call_pair(&mut self) -> Result<(String, String), ExpressionError> {
        self.expect(Token::Open, "expected '('")?;
        let first = self.string_argument()?;
        self.expect(Token::Comma, "expected ',' between string arguments")?;
        let second = self.string_argument()?;
        self.expect(Token::Close, "expected ')' after the arguments")?;
        Ok((first, second))
    }

    fn string_argument(&mut self) -> Result<String, ExpressionError> {
        let offset = self.offset();
        let Some(Token::Text(text)) = self.next() else {
            return Err(ExpressionError::syntax(
                offset,
                "expected a quoted string argument",
            ));
        };
        Ok(text)
    }
}

fn lex(source: &str) -> Result<Vec<Spanned<'_>>, ExpressionError> {
    let mut tokens = Vec::new();
    let mut offset = 0;
    while let Some(character) = source[offset..].chars().next() {
        let start = offset;
        offset += character.len_utf8();
        if character.is_whitespace() {
            continue;
        }
        if tokens.len() == MAX_TOKENS {
            return Err(ExpressionError::syntax(
                start,
                "expression exceeds the token limit",
            ));
        }
        let bytes = source.as_bytes();
        let equals = bytes.get(offset) == Some(&b'=');
        let token = match character {
            '(' => Token::Open,
            ')' => Token::Close,
            ',' => Token::Comma,
            '=' if equals => Token::Compare(Compare::Eq),
            '!' if equals => Token::Compare(Compare::Ne),
            '<' if equals => Token::Compare(Compare::Le),
            '>' if equals => Token::Compare(Compare::Ge),
            '+' if equals => Token::Assign(Assign::Add),
            '-' if equals => Token::Assign(Assign::Subtract),
            '=' => Token::Assign(Assign::Set),
            '<' => Token::Compare(Compare::Lt),
            '>' => Token::Compare(Compare::Gt),
            '.' if !bytes.get(offset).is_some_and(u8::is_ascii_digit) => Token::Dot,
            '"' => {
                offset = quoted_end(bytes, offset)
                    .ok_or_else(|| ExpressionError::syntax(start, "unterminated string"))?;
                let value = ron::from_str::<String>(&source[start..offset])
                    .map_err(|_| ExpressionError::syntax(start, "invalid string escape"))?;
                Token::Text(value)
            }
            '0'..='9' | '+' | '-' | '.' => {
                offset = number_end(bytes, start);
                let value = source[start..offset]
                    .parse::<f64>()
                    .ok()
                    .filter(|value| value.is_finite())
                    .ok_or_else(|| ExpressionError::syntax(start, "expected a finite number"))?;
                Token::Number(value)
            }
            character if identifier_start(character) => {
                offset += source[offset..]
                    .chars()
                    .take_while(|character| identifier_rest(*character))
                    .map(char::len_utf8)
                    .sum::<usize>();
                Token::Name(&source[start..offset])
            }
            _ => return Err(ExpressionError::syntax(start, "invalid character")),
        };
        if equals && matches!(character, '+' | '-' | '<' | '>' | '!' | '=') {
            offset += 1;
        }
        tokens.push(Spanned { token, start });
    }
    Ok(tokens)
}

fn quoted_end(bytes: &[u8], mut offset: usize) -> Option<usize> {
    while let Some(&next) = bytes.get(offset) {
        offset += 1;
        match next {
            b'"' => return Some(offset),
            b'\\' => offset += 1,
            _ => {}
        }
    }
    None
}

fn number_end(bytes: &[u8], mut offset: usize) -> usize {
    if matches!(bytes.get(offset), Some(b'+' | b'-')) {
        offset += 1;
    }
    let digits = |index: &mut usize| {
        while bytes.get(*index).is_some_and(u8::is_ascii_digit) {
            *index += 1;
        }
    };
    digits(&mut offset);
    if bytes.get(offset) == Some(&b'.') {
        offset += 1;
        digits(&mut offset);
    }
    if matches!(bytes.get(offset), Some(b'e' | b'E')) {
        offset += 1;
        if matches!(bytes.get(offset), Some(b'+' | b'-')) {
            offset += 1;
        }
        digits(&mut offset);
    }
    offset
}
