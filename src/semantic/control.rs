use crate::parser::Stmt;

pub(crate) fn terminates(statements: &[Stmt]) -> bool {
    for statement in statements {
        let terminated = match statement {
            Stmt::Return(..) | Stmt::Break(_) | Stmt::Continue(_) => true,
            Stmt::Block(body) => terminates(body),
            Stmt::If(_, then_branch, Some(else_branch), _) => {
                terminates(then_branch) && terminates(else_branch)
            }
            Stmt::Match { arms, .. } => {
                arms.len() == 2 && terminates(&arms[0].body) && terminates(&arms[1].body)
            }
            _ => false,
        };
        if terminated {
            return true;
        }
    }
    false
}

pub(crate) fn always_returns(statements: &[Stmt]) -> bool {
    for statement in statements {
        let returns = match statement {
            Stmt::Return(..) => true,
            Stmt::Block(body) => always_returns(body),
            Stmt::If(_, then_branch, Some(else_branch), _) => {
                always_returns(then_branch) && always_returns(else_branch)
            }
            Stmt::Match { arms, .. } => {
                arms.len() == 2 && always_returns(&arms[0].body) && always_returns(&arms[1].body)
            }
            _ => false,
        };
        if returns {
            return true;
        }
    }
    false
}
