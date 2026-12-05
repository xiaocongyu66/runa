# Runa

Runa 是一门无垃圾回收器的脚本语言，用显式所有权换取内存安全：值语义、arena 作用域、`Ref`/`WeakRef` 显式引用计数、与 `own` 移动语义共同决定每个字节何时被释放，运行结束时整体回收，没有后台收集器、没有帧扫描。

它面向可嵌入与可托管场景：宿主给定一次运行的资源上限，程序无论正确执行、正常报错还是触及预算上限，都以可预期的结果收场，不会让进程崩溃或留下不一致状态。

语言规范定义在 [LANGUAGE.md](LANGUAGE.md)，那是唯一权威；本文件只介绍定位、快速上手与资源模型。

## 快速上手

```bash
cargo build --release
./target/release/runa run examples/hello.rua      # 直接运行源码
./target/release/runa run examples/functions.rua  # 函数、递归与打印
./target/release/runa check examples/hello.rua    # 只做静态检查，不执行
./target/release/runa compile examples/hello.rua out.ruac
./target/release/runa run out.ruac                # 重新验证后执行字节码
```

嵌入方式：

```rust
use runa::{Budget, compile, run_with_budget};

fn main() -> Result<(), runa::Error> {
    let program = compile("print(1 + 2)")?;
    let budget = Budget::embedded();
    let _report = run_with_budget(&program, &mut std::io::stdout(), &budget, &mut |_warning| true)?;
    Ok(())
}
```

## 语言要点

基础类型为 `Int`、`Bool`、`String`，复合类型有数组、record、`Ref<T>`/`WeakRef<T>`、`Result<T, E>`、`Option<T>`、`own T` 和一等的函数值与闭包。`var` 绑定允许对元素与字段做变更，`let` 绑定不可变；对复合值的任何一次变更都先在 arena 外复制整棵根树，待所有路径、索引、类型与配额检查通过后才原子提交，失败时原有对象、长度、已用字节与根绑定一律保持原样。

编译期保证比运行期更早发现问题。每个程序在被 `run` 执行前都要通过 typed verifier：常量索引、局部槽位、函数索引、跳转目标、控制流合流，以及操作数栈类型、局部初始化、复合类型布局、record 变更路径、引用操作所有权、own 元数据与闭包捕获。非法字节码在解码阶段即被拒绝，`Program::from_bytes` 与 CLI 每次加载都会重新验证。

## 资源模型

一次运行消耗四类资源，各自独立计量：指令数、VM 活跃值槽、调用深度，以及受管内存。前三类超限返回带作用域、维度、已用/剩余/请求量与硬上限的结构化详情，宿主据此判断是调大预算还是终止任务。

### 受管内存是单一共享总额

`run_with_budget` 把 `Budget.memory` 当作整次运行的**总额**，而不是把 arena、运行期字符串、RC 堆、own 堆切成四份各自独立的配额。

这里的关键语义是**余额等于当前同时存活的字节数，不是累计分配量**。四种受管资源都在真实分配时向同一账本 charge，并在各自真实的释放点退款：

| 资源 | 退款时点 |
| --- | --- |
| arena 对象 | 所在作用域退出或展开 |
| 运行期字符串 | 所在作用域退出或展开 |
| `Ref`/`WeakRef` | 最后一个强引用或弱引用生命周期结束 |
| `own` 值 | `take` 或 drop 的实际消费点 |

因此长任务只需给出**峰值**而不是历史总量。一个循环里每轮 `let values = [1, 2, 3, 4]` 会不断借用并归还同一份额度，总额不会随迭代次数线性增长：

```rust
use runa::{Budget, BudgetPool, compile, run_with_budget};

fn main() -> Result<(), runa::Error> {
    let source = "var i = 0\nwhile i < 10_000 {\n    let values = [1, 2, 3, 4]\n    i = i + 1\n}";
    let program = compile(source)?;
    let mut budget = Budget::embedded();
    // 仅够一个数组的峰值，循环结束后额度会归还并被下一轮复用
    budget.memory = BudgetPool {
        soft: 256,
        hard: 256,
    };
    let mut output = Vec::new();
    run_with_budget(&program, &mut output, &budget, &mut |_warning| true)?;
    Ok(())
}
```

`move`、transfer、跨作用域逃逸只在账本内转移归属，不重复收费；超额发生在具体那条分配指令上，失败时账本与该资源池的用量都保持原样，不会留下半提交状态。

软阈值在指令边界触发一次 `Memory` 维度的 `BudgetWarning`，宿主回调返回 `false` 即中止，且当前那次申请不会提交。

### 单一路径权威，且不假装覆盖进程内存

同一个 run 内只可能有一条规则在裁决分配：附了共享账本就以账本为准，没附就按各池自己的配额。这是由 `MemoryAuthority` 这个类型保证的——每个 charge 点对它做穷尽匹配，不可能出现"两边都查"（用池消息盖掉结构化详情）或"两边都不查"（静默关掉配额）。`run`、`run_with_limits`、`run_with_rc_limit`、`run_with_own_limit` 不附账本，保持原有的逐池语义与错误文本不变。

账本只约束已经纳入逻辑计量的运行期分配：内联短字符串与 Program 常量池不计入。它不是进程 RSS 限制，也不覆盖宿主自身分配、分配器预留容量或操作系统层面的内存压力。

### 无 GC 的既定边界

没有 tracing GC，所以引用环不会自动回收：由强 `Ref` 构成的环会持续占用额度，需要程序用 `WeakRef` 显式打破它。词法作用域退出同样不会销毁仍被引用的 `Ref` 或 `own` 值。这不是待修的缺陷，而是显式所有权换来的代价。

**超限错误不携带作用域归因**：detail 的 scope 固定为 run 级，宿主只能据维度与数量选择调大预算或终止，不能据此定位到某个作用域，脚本层也无法接住"我这个小作用域超了，分块重试"。首版如此，是共享账本之后才谈得上的增强。

## 调试辅助

`check` 做完整静态检查而不执行；`compile`/`run` 支持版本化 `.ruac` 字节码；`Error::resource_detail()` 返回 `BudgetExhausted`，包含作用域、资源维度、`requested`、`remaining` 与 `limit`，方便宿主区分"指令预算耗尽"、"arena 配额超限"与"共享内存总额超限"。

## 开发

```bash
cargo test --lib --bins --tests      # 354 passed
cargo test --release --lib --bins --tests
cargo clippy --all-targets --all-features -- -D warnings
```

当前尚未作为阶段 5 退出条件完成的门禁：Miri 需 nightly 且未在本轮运行，`--all-targets` 会启动长时基准而未完整执行，`fuzz/` 目标本轮未复跑。见 [LANGUAGE.md](LANGUAGE.md) 第 9 节"当前未实现"。