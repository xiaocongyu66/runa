# Runa 语言规范（当前实现）

本文描述 `/root/runa` 中当前已实现的 Runa 源码语言与运行模型。它不把计划中的 FFI 或工具功能当作既有能力；尚未实现的部分在文末列出。

## 1. 程序与执行

- 源文件扩展名为 `.rua`；命令行提供 `runa run <file.rua>` 执行入口和 `runa check <file.rua>` 静态检查入口。
- 源码依次经过词法分析、语法分析、静态语义检查、字节码编译和字节码虚拟机执行。
- 程序由顶层语句与顶层函数声明组成。没有 `main` 时，执行从第一条顶层语句开始，顶层语句到达 `Halt` 后结束；函数声明本身不执行，只登记到调用表。存在入口 `main` 时，执行从该函数开始，入口模块不得再有可执行顶层语句。
- Rust 库 API 提供 `compile(source)`、`compile_file(path)`、`run(program, output, instruction_limit)`、`run_with_limits` 和 `run_with_rc_limit`。`compile` 编译单一源码字符串且不解析文件导入；`compile_file` 从入口文件解析静态模块依赖。一个已编译 `Program` 可重复运行；每次运行创建新的操作数栈、调用帧、局部变量存储、复合值 arena、动态字符串池和独立 RC 堆，运行结束后整体释放。

## 2. 词法与语法

### 2.1 字符与 token

- 标识符格式为 ASCII 字母或 `_` 开始，后接 ASCII 字母、数字或 `_`。
- 整数为十进制有符号 64 位；源码字面量先解析为更宽中间值，再由编译阶段检查范围。数字下划线只允许出现在数字之间，例如 `1_000`。
- 字符串用双引号括起，支持 `\\n`、`\\r`、`\\t`、`\\"`、`\\\\` 转义；不支持跨行字符串。
- `//` 开始单行注释。换行和分号 `;` 都可分隔语句。
- `true`、`false` 是布尔字面量；`let`、`var`、`if`、`else`、`while`、`for`、`break`、`continue`、`print`、`fn`、`return`、`type`、`match` 是关键字。`in` 在 `for` 头部作分隔符使用。
- `:`、`,`、`->`、`?` 是类型、函数签名或传播标点；`import`、`export`、`from`、`as` 用于具名模块导入和函数导出。

### 2.2 语句形式

```text
let identifier = expression
let identifier: Type = expression
var identifier = expression
var identifier: Type = expression
identifier = expression
print(expression)
expression
drop(identifier)
if expression { statements } [else { statements }]
if expression { statements } else if expression { statements } [else { statements }]
while expression { statements }
for binding in iterable { statements }
break
continue
return expression
match expression {
    Ok(name) { statements }
    Err(name) { statements }
}
match expression {
    Some(name) { statements }
    None { statements }
}
fn name(param: Type, ...) -> Type { statements }
export fn name(param: Type, ...) -> Type { statements }
type Name = { field: Type, ... }
import { name, remote as local } from "./relative.rua"
{ statements }
```

`let` 和 `var` 都必须初始化。类型标注可选；未标注时从初始化表达式推断，标注时初始化表达式必须恰好匹配标注类型，不进行隐式转换。`let` 创建不可变绑定；`var` 创建可变绑定。赋值是语句而非表达式，只允许赋给已可见的可变绑定，且赋值值的类型必须与声明时确定的类型相同。

数组字面量写作 `[expr, ...]`，元素类型必须齐次；record 字面量写作 `Name { field: expr, ... }`，字段按名匹配声明布局。索引和字段访问写作 `value[index]`、`value.field`。mutation 写作 `root[index] = value`、`root.field = value` 或嵌套路径 `root[0].field = value`；只有根路径从可变局部绑定开始才合法。

`fn` 只能出现在顶层；函数体内不允许再声明函数。`export` 只能修饰顶层具名函数，`import` 也只能出现在模块顶层；依赖模块只允许函数声明，不允许变量初始化或其他顶层可执行语句。`return` 只能出现在函数体内，且函数必须返回单值（无 void 函数）。语句及表达式按源码顺序遍历；静态检查不会因执行时不可达或短路而跳过后续源码。表达式求值顺序见第 5 节。

必然终止语句后的首条源码是编译错误，而不是静默忽略。适用形式包括直接 `return`、`break`、`continue`、内部必然终止的显式块、`if/else` 两分支都终止，以及 `match` 的 Ok/Err 或 Some/None 两分支都终止。`while` 保守视为可能自然结束，即使循环体必然终止，也不把循环整体视为必返或必终止。错误类别为 `Compile`，Span 指向后续首条不可达语句。

### 2.3 表达式及优先级

从低到高排列；同一层二元运算符左结合：

1. `||`
2. `&&`
3. `==`、`!=`
4. `<`、`<=`、`>`、`>=`
5. `+`、`-`
6. `*`、`/`、`%`
7. 一元 `-`、`!`
8. 字面量、变量、函数调用、方法调用、括号表达式、数组字面量、record 字面量、索引与字段访问、后缀 `?`

逻辑运算短路：`&&` 在左侧为 `false` 时不计算右侧；`||` 在左侧为 `true` 时不计算右侧。逻辑运算符两侧必须为 `Bool`；即使运行时短路，右侧仍会进行完整静态名称与类型检查。

函数调用写作 `name(arg1, arg2)`，实参从左到右求值。函数可被前向引用和递归调用，调用表达式作为基本表达式参与更上层运算。`length`、`slice`、`join`、`split`、`ref` 是具有固定静态签名的原生函数；当用户声明同名函数时，用户函数优先。`Ok` 与 `Err` 是保留的 Result 构造器，不能声明同名函数。`Some` 与 `None` 只作为 Option match 模式，不是表达式构造器。Ref 方法写作 `receiver.get()`、`receiver.set(value)`、`receiver.downgrade()` 和 `weak.upgrade()`，支持链式调用；方法调用也可作为丢弃返回值的表达式语句。

模块以 `.rua` 文件为单位。入口模块可通过 `import { remote as local } from "./relative.rua"` 导入具名导出函数；相对路径以导入文件所在目录为基准，必须指向 `.rua` 文件。只有 `export fn` 声明的函数可被其他模块导入，导入别名在当前模块内使用；默认导出、变量导入/导出、重导出、绝对路径、包名和动态导入不支持。模块依赖在执行前静态解析并按规范化文件路径去重；循环依赖编译失败。依赖模块只能声明函数，不执行依赖模块初始化代码；入口模块的顶层语句按源码顺序执行。只有入口模块的 `main` 具有 CLI 入口语义；依赖模块中名为 `main` 的函数只是普通函数。

### 2.4 for-in 与 Range

`for binding in iterable { statements }` 遍历一个序列，每轮把当前元素绑定到 `binding`。可选迭代对象当前有两种：

- **数组 `[T]`**：按索引顺序产生元素，`binding` 的类型为 `T`。迭代次数由进入循环前取得的数组长度决定。
- **Range `start..end`**：按整数顺序产生 `start, start + 1, ...`，不含 `end`，`binding` 的类型为 `Int`。两侧必须是 `Int` 表达式。当 `start >= end` 时循环执行零次，不视为错误。

`..` 的优先级低于所有二元运算符，因此两侧是普通表达式；`a + 1..b` 等价于 `for` 的一个迭代对象，不计入 `??` 之类的大表达式。Range **不是一个值**：只能作为 `for` 的迭代对象书写，不能赋给变量、传给函数或存入 record。

迭代对象在循环开始前求值一次，因此循环体内改变迭代依据中的变量不会扩大或缩小本轮迭代。循环变量在循环体作用域内可见，遵循与 `let` 相同的遮蔽与重复声明规则，且不得在循环体内被赋值。`break` 退出循环并在跳转前释放已进入的循环作用域；`continue` 继续下一轮，且**在下一轮之前推进游标**，因此不会导致死循环。

### 2.5 函数

```text
fn add(a: Int, b: Int) -> Int {
    return a + b
}
```

- 每个参数和返回类型都必须显式标注，类型可为 `Int`、`Bool`、`String`、齐次定长数组 `[T]`、已声明的命名 record、`Result<T, E>`、`Ref<T>`、`WeakRef<T>`、`Option<T>` 或 `fn(T, U) -> R`；不支持类型省略、泛型或默认参数。参数可写 `own x: T`，返回类型可写 `own T`；`own` 是绑定/参数/返回修饰符，不是类型。
- 函数名在整个文件唯一；函数名与变量名属于不同命名空间。
- 实参个数和类型必须匹配声明；调用表达式类型为声明的返回类型。
- 函数必须在所有可达控制流路径上 `return` 符合声明类型的值。当前保守分析识别顺序语句中的直接 `return`、必返显式块、`if/else` 两分支都必返，以及 Ok/Err 或 Some/None 两分支都必返的 `match`；循环一律不视为必返（包括 `while true`）。可达末尾仍未返回是编译期类型错误，必然终止后的源码是 `Compile` 错误。
- 可选的入口函数必须写作 `fn main() -> Result<T, E>`，无参数。存在时入口模块不得包含可执行顶层语句；`Ok(T)` 正常结束且不自动打印，`Err(E)` 在 CLI 中格式化到标准错误并以退出码 1 结束。没有 `main` 时保持顶层脚本行为。

## 3. 作用域与名字

- 每个程序和显式块具有词法作用域；`if`、`else`、`while`、`for` 主体也分别处于块作用域。`for` 的循环变量在循环体作用域内可见，变量名与普通 `let` 同样参与遮蔽规则，且在同一个 `for` 体内不可被重新声明。
- 内层作用域可遮蔽外层名字；同一作用域中重复声明同名局部变量是错误。
- 变量在声明点之后可见；未知变量是名称错误。
- `break` 和 `continue` 只能出现在循环体内，分别退出最近一层循环或继续最近一层循环的下一次迭代。在 `for` 中，`continue` 在下一次迭代前仍会推进游标，因此不会造成死循环。
- 每个函数拥有独立调用帧与独立局部作用域；参数默认按值传入，`own` 参数按移动语义传入，函数内局部变量与调用者的同名变量互不影响。顶层函数不能捕获顶层或其他函数的局部变量；闭包可按第 4.5 节规则捕获词法作用域中的值。
- `drop(identifier)` 显式释放简单局部绑定持有的 Ref/WeakRef 计数或 own 值；释放后该绑定不可再读取、赋值、mutation 或重复 drop。块、分支、循环体作用域正常退出时也释放其中绑定；`break` 和 `continue` 在跳转前释放被退出的循环作用域；函数返回释放当前帧局部和临时操作数。
- 变量名和函数名在语义分析阶段解析为本次编译内的绑定身份；编译器消费这些身份生成引用，并独立分配局部槽位。当前采用单调分配，不在块退出时复用，以简化复合类型、初始化状态与显式 drop 验证；区域的活跃槽位峰值由 region budget 摘要记录，运行时按栈预算扣减。这一布局机制不改变词法作用域或变量可见性。

## 4. 类型系统

当前静态类型包括：

- `Int`：有符号 64 位整数。
- `Bool`：`true` 或 `false`。
- `String`：UTF-8 字符串值。
- `[T]`：齐次、定长数组；元素类型可为任意已定义类型。
- 命名 record：由 `type Name = { field: Type, ... }` 声明，字段固定、按声明顺序布局，类型按名称区分。
- `Result<T, E>`：显式成功或失败值；`T` 与 `E` 可为任意已定义类型，不进行隐式错误转换。
- `Ref<T>`：显式共享的单线程引用计数值；拷贝 Ref 增加强计数，不复制 `T` 本身。
- `WeakRef<T>`：不增加强计数的弱引用；`upgrade()` 产生 `Option<Ref<T>>`。
- `Option<T>`：最小可选值；当前只由 `WeakRef.upgrade()` 产生，并支持 `Some(name)`/`None` match，不提供 `Some`/`None` 表达式构造器或 Option `?`。
- `fn(T, U) -> R`：函数值类型；可用于局部标注、record 字段、数组元素、Result/Option、Ref 以及函数参数和返回。函数值签名不含 own 修饰符。
- `own T`：只能作为 `let own`、`fn f(own x: T)` 或 `fn f() -> own T` 中的修饰符；不能写 `var own`、类型位置 `own`、`Array<own T>` 或 own 嵌套。

数组与 record 都是纯值。Result 也遵循纯值规则：赋值、参数传递、返回和从 Result 提取聚合 payload 时递归复制，修改副本不影响来源。赋值、函数参数传递、函数返回以及从容器读取复合元素或字段时，都会递归复制完整复合树；修改一个副本不影响来源。Ref 与 WeakRef 是身份值：赋值、传参、返回和容器读取复制的是句柄并增加相应计数，不复制 pointee；`Ref` 的 `==`/`!=` 比较身份，`WeakRef` 同理，两者之间不相等。own 绑定是移动所有者：移动到另一个 own 绑定、own 参数、own 返回或 `ref`/`set` 后源绑定失效；普通绑定不能接收 own 值，必须显式 `clone()`。字符串内容不可变，常量字符串与运行期生成的字符串都可按值复制其索引。record 类型定义不允许递归；当前不支持混合元素数组、动态增删字段、结构子类型和隐式类型转换。

变量类型由字面量或初始化表达式推断；函数参数和返回类型必须显式标注。当前不支持 null 或泛型。

运算规则：

- `-`、`*`、`/`、`%` 的操作数必须为 `Int`，结果为 `Int`。`+` 在两侧均为 `Int` 时为整数加法；两侧均为 `Str` 时为字符串拼接，结果为 `Str`，与原生 `concat` 等价。两侧类型必须一致，混用（如 `"a" + 1`）是类型错误。
- `<`、`<=`、`>`、`>=` 接受 `Int`，结果为 `Bool`。
- `==`、`!=` 要求两侧类型相同，结果为 `Bool`。字符串按内容比较，数组与 record 按递归元素或字段深相等，Ref/WeakRef 按身份比较；函数值不支持深相等，`Ref<fn(...)>` 仍按 Ref 身份比较。
- `&&`、`||`、`!` 只接受 `Bool`。
- `if` 和 `while` 条件必须为 `Bool`。
- 数组索引必须为 `Int` 且结果在 `0..length` 内；record 字段访问必须使用该 record 已声明且可见的字段名。

### 4.1 原生集合函数

原生函数沿用普通具名调用语法，不使用闭包或函数值：

| 签名 | 行为 |
|---|---|
| `length(value: String) -> Int` | Unicode scalar value 数量 |
| `length(value: [T]) -> Int` | 数组元素数量 |
| `slice(value: String, start: Int, end: Int) -> String` | 按 Unicode scalar value 取半开区间 `[start, end)` |
| `slice(value: [T], start: Int, end: Int) -> [T]` | 数组切片，结果元素继续遵循深复制值语义 |
| `join(values: [String], separator: String) -> String` | 按顺序用分隔符连接 |
| `split(value: String, separator: String) -> [String]` | 按非空字面子串拆分，保留空字段 |
| `concat(left: String, right: String) -> String` | 顺序拼接两个字符串 |
| `toString(value: Int) -> String` | 十进制表示 |
| `toString(value: Bool) -> String` | `"true"` 或 `"false"` |
| `ref(value: T) -> Ref<T>` | 创建显式共享引用；`T` 从实参或期望类型上下文推断；实参为 own 值时转移其负载并使源绑定失效 |

`slice` 的负索引按 `length + index` 解释；起点和终点必须落在 `0..=length` 且 `start <= end`，否则返回运行时错误。普通数组索引 `xs[i]` 仍只接受非负索引。`split` 的空分隔符返回运行时错误；空输入产生一个空字符串字段。`map` 和 `filter` 需要回调式集合接口，当前未实现。

类型不匹配在执行前报告，不通过运行期转换补救。

### 4.2 Result、传播与 match

`Ok(value)` 和 `Err(error)` 各接收一个参数，但必须从期望类型上下文推导完整 `Result<T, E>`，例如变量标注、函数返回类型、调用实参、record 字段或数组元素类型。缺少期望类型、payload 类型不匹配或错误类型不一致都是静态类型错误；不进行隐式错误转换。

后缀 `expr?` 的操作数必须为 `Result<T, E>`，所在函数或入口 `main` 必须返回 `Result<U, E>`，且错误类型完全一致。成功时表达式产生 `T`；失败时以 `Err(E)` 从当前函数提前返回，后续语句不执行。`?` 不捕获算术、越界或配额等运行时错误。

`?` 是"传播一个已经构造出来的 `Err`"的语法缩写，不是"捕获运行时错误"的机制。除零、越界、溢出、配额耗尽等运行时故障直接终止当前 run 并返回给宿主，`?` 对它们无效。要让某个索引或算术操作可恢复，必须显式返回 `Result` 的安全访问函数，再对其用 `?`：

```text
fn safe_get(values: [Int], index: Int) -> Result<Int, String> {
    if index < 0 { return Err("negative index") }
    if index >= length(values) { return Err("out of bounds") }
    return Ok(values[index])
}

fn total(values: [Int]) -> Result<Int, String> {
    let first = safe_get(values, 0)?
    let second = safe_get(values, 1)?
    return Ok(first + second)
}
```

直接写 `values[index]` 越界仍会终止 run；`values[index]?` 不是合法恢复路径，因为下标表达式的静态类型是 `Int` 而非 `Result`。这条规则让每个运行时故障的可见位置保留在源码上，而不是被隐式套上一层 `Result`。

```text
fn parse(value: Result<Int, String>) -> Result<Int, String> {
    let parsed = value?
    return Ok(parsed + 1)
}

fn classify(value: Result<Int, String>) -> Int {
    match value {
        Ok(number) { return number }
        Err(message) { return length(message) }
    }
}
```

`match` 是语句，不是表达式：分支体是语句块，`match` 整体不产值，因此不能出现在需要表达式的位置。这与 `if`、`while` 一致——`match` 不引入"块产值"语义，也就不会连锁要求 `if` 也能产值。`match` 接受 Result 或 Option。Result match 必须恰好包含一个 `Ok(name)` 和一个 `Err(name)` 分支，payload 分别按 `T`、`E` 绑定；Option match 必须恰好包含一个 `Some(name)` 和一个 `None` 分支，payload 按 `T` 绑定。缺支、重复支、类型不匹配或通配支是静态错误。payload 绑定为各自分支内的不可变局部变量。分支间逗号可省略，换行或分号也可分隔。

不提供 `_` 通配模式：穷尽性靠"必须写全所有变体"达成，强度等同通配符穷尽检查，但不存在"通配支掩盖漏处理"的可能。没有用户定义枚举，也就不存在枚举变体覆盖问题；该规则随用户枚举引入时同步扩展。

### 4.3 Ref、WeakRef 与显式 drop

```text
var r = ref(1)
let copy = r
print(r.get())          // Ok(1)
print(r.set(2))         // Ok(2)
var weak = r.downgrade()
match weak.upgrade() {
    Some(strong) { print(strong.get()) }
    None { print("dead") }
}
drop(r)
```

- `r.get()` 返回 `Result<T, String>`，成功 payload 是 pointee 的独立值副本；聚合 payload 继续递归深复制。`r.set(value)` 写入该值并返回 `Result<T, String>`，成功 payload 是写入值的独立副本。get/set 使用运行时借用标志；冲突返回 `Err(String)`，不会 panic。
- `r.downgrade()` 消耗一个强引用并返回不增加强计数的 `WeakRef<T>`。`weak.upgrade()` 返回 `Option<Ref<T>>`；强计数仍为正时产生 `Some`，否则产生 `None`。
- 强计数归零立即释放 pointee 并级联释放其中 Ref/WeakRef；弱引用保留 tombstone，最后一个弱引用释放后回收 slot。循环引用不会自动检测，必须用 WeakRef 显式打破。
- `drop(r)` 显式释放绑定持有的计数；作用域退出、`break`/`continue` 和函数返回也会释放相应计数。失效强引用不能由脚本构造；WeakRef upgrade 不会产生失效 Ref。
- 不做隐式解引用、隐式引用捕获、借用检查、生命周期标注、跨堆迁移或多线程支持。

### 4.4 own 移动语义

```text
let own a = [1, 2, 3]
let own b = a          // 移动；a 失效
let own c = b.clone()  // 显式复制；b 保持有效
print(c[1])            // 2
let shared = ref(c)    // 负载转移到 RC 堆；c 失效
```

- `let own x = expr` 创建不可变 own 绑定。若 `expr` 是非 own 值，先复制进独立 own 堆；若 `expr` 是 own 值，则移动并使源绑定失效。`let x = own_value` 是编译错误，必须写 `let x = own_value.clone()`。
- `fn f(own x: T)` 在调用时移动实参，`fn f() -> own T` 把返回值所有权转移给调用方。未标 `own` 的参数和返回仍遵循纯值复制。
- `own_value.clone()` 显式复制 own 负载，源绑定保持有效；`own_value[index]` 与 `own_value.field` 只读取并复制所选组件，不移动源，也不隐式复制整个 own 值。
- own 绑定不可做根 mutation，不能普通 `Load`、`print`、比较或嵌入数组/record/Result/Option。own 值不能嵌套；`var own`、类型位置 `own` 和 `Array<own T>` 均为编译错误。
- `drop(own_value)` 可显式释放 own 绑定；释放后该绑定不可再读取、赋值、mutation 或重复 drop。作用域退出、`break`/`continue` 和函数返回也会释放仍持有的 own 值。
- moved 分析按控制流保守合流：任一路径移动后，后续使用即编译错误；分支分析相互独立；循环体内声明的 own 绑定每轮重新初始化。
- own 值存放在独立 own 堆，聚合负载不进入 arena；字符串持有独立副本，Ref/WeakRef 叶子按 RC 规则保留和释放。`ref(own_value)` 与 `r.set(own_value)` 可把 owned 树移入 RC slot。
- 不做借用检查、生命周期、Ref→own unwrap、移动优化或分帧。

### 4.5 闭包与函数值

```text
let offset = 2
let add = fn(x: Int) -> Int { return x + offset }
print(add(3))          // 5

let own values = [4]
let own first = fn() -> Int { return values[0] }
print(first())         // 4
```

- 匿名闭包写作 `fn(x: T, ...) -> R { statements }`；函数类型写作 `fn(T, ...) -> R`。闭包参数和返回必须显式标注，首版不支持闭包参数/返回 `own` 修饰符。
- 顶层函数名可直接调用，也可作为无环境函数值使用。函数值调用使用 `f(args)` 或 `(expression)(args)`；实参类型和个数在编译期检查。
- 普通变量在闭包创建时按值捕获当前快照，之后外部赋值、mutation 或重新绑定不影响闭包。捕获多个名字时每个名字只捕获一次。
- `Ref<T>` 捕获保留强引用，闭包通过 get/set 看到最新值；`WeakRef<T>` 捕获保留弱引用。非 own 闭包复制时递归保留捕获树的 Ref/WeakRef 叶子。
- own 变量捕获时移动进闭包环境，外部绑定立即失效；捕获 own 的闭包必须绑定为 `let own f = ...`。own 闭包调用消费该闭包，需要再次调用时必须显式 `clone()`。
- 非 own 闭包是纯值：赋值、传参、返回和聚合嵌入都会深复制环境。own 闭包保持线性 own 语义，不能隐式拷贝或嵌入数组/record/Result/Option，也不能移入 `Ref`/`WeakRef`（`ref(own_closure)` 与 `r.set(own_closure)` 为编译期错误），因为 RC slot 不保留捕获的 own 性。
- 非捕获函数值不分配环境；非 own 闭包环境位于 arena，own 闭包环境位于 own 堆。作用域退出、显式 `drop`、函数返回和运行结束按既有规则释放环境及捕获叶子。
- 闭包捕获列表在编译期解析，支持词法遮蔽和嵌套闭包。递归闭包首版明确拒绝；顶层函数递归不受影响。
- 不做隐式引用捕获、借用捕获、Fn/FnMut/FnOnce 分类、闭包环境单独引用计数或函数值深相等。模块可通过函数签名传递和返回闭包。

## 5. 求值与运行时

- 二元表达式按从左到右的顺序求值；函数实参按从左到右求值；`print` 的表达式恰好求值一次。短路逻辑按第 2.3 节规则执行。语义检查阶段按源码遍历顺序检查语句和表达式，并不会因运行时短路而跳过右侧检查。
- 整数运算采用 checked 运算；溢出、除零和不可表示的除法/取模结果会产生运行时错误，不执行环绕运算。
- `print(expression)` 将表达式值写成一行；字符串输出其内容，布尔输出 `true` 或 `false`，整数输出十进制表示，数组输出 `[item, item]`，record 输出 `Name { field: value, ... }`，Result 输出 `Ok(value)` 或 `Err(error)`，Option 输出 `None` 或 `Some(value)`，Ref/WeakRef 输出包含 slot 与 generation 的诊断身份字符串，函数值输出模板身份而不暴露捕获环境。
- 虚拟机为字节码维护操作数栈、局部槽位和调用帧。函数调用为每次调用分配独立局部帧，返回时释放该帧并把返回值压回调用者操作数栈。
- `compile` 在返回 `Program` 前通过内部验证器检查常量索引、局部槽位、函数索引、调用实参栈效果、跳转目标、栈下溢和控制流合流。verifier 跟踪操作数栈类型、局部变量初始化状态与复合类型布局，验证 Result/Option 的构造、判别与 payload 提取、Ref/WeakRef 引用操作与显式 drop、局部 dropped 状态、类型图无环与深度、own 元数据与 owned 操作数标记、局部 moved 状态、own 构造/移动/克隆/投影、Call/Return 所有权匹配、Fn 类型与函数值/闭包元数据、MakeClosure 捕获校验与 CallIndirect 调用验证，以及 scope 进入/退出与 region 预算一致性。`run` 只执行已编译和验证的 `Program`，不重复验证。验证器把主程序和每个函数体当作独立区域，禁止跨区域跳转或落穿，并拒绝函数体中的 `Halt`。
- 每条实际执行的字节码指令均计入 Budget；`run_with_budget` 按 `instruction_batch` 批量扣减，嵌入预设为 64，批处理预设为 4096。软阈值触发一次 `BudgetWarning` 回调，宿主返回 `false` 时立即中止；硬阈值返回 `Resource`。`BudgetWarning` 和 `Error::resource_detail()` 包含作用域、资源维度、已用/剩余/请求量和硬上限；指令耗尽详情中的 `requested` 是下一条指令的单步额度，`remaining` 是当前批次预扣前尚未预留的额度。旧 `run` API 保留原有错误消息且不附带结构化详情。
- `Budget.memory` 是 `run_with_budget` 的单次运行**共享总额**，其语义是"当前同时存活的逻辑字节上限"，不是累计分配上限：arena、运行期动态字符串、RC 堆和 own 堆四类受管分配都向同一账本 charge，并在真实释放点 refund——arena/字符串在作用域退出或展开时释放并退还，RC 在最后一个强引用或弱引用生命周期结束时退还，own 在 `take`/drop 的实际消费点退还。因此长任务只需给出峰值而非历史总量；释放的额度会被后续分配复用。move、transfer 与跨作用域逃逸只转移归属，不重复收费；`memory.soft <= memory.hard` 在配置校验时检查。只有一条权威生效：附加共享账本时，各资源池自身的上限由账本统一裁定，不再做重复的池级检查；未附加账本的旧 API 才逐池检查。计费对象是已纳入逻辑计量的运行期分配：内联短字符串与 Program 常量池不计入，运行期分配的字符串才计入。超限在触发分配的指令位置返回 `Resource`，消息为 `shared memory budget exceeded`，detail 的 `dimension` 为 `Memory`，并给出 `requested`、`remaining` 与 `limit`；分配失败时账本与该资源池的用量都保持不变。软阈值在指令边界触发一次 `Memory` 维度的 `BudgetWarning`，宿主返回 `false` 即中止且当前申请未提交。**该错误不携带"哪个作用域超限"的归因信息**：detail 的 scope 固定为 run 级，宿主只能据内存维度与数量选择调大预算或终止，不能据此缩小某个作用域。旧 `run`/`run_with_limits`/`run_with_rc_limit`/`run_with_own_limit` 不附加共享账本，各自保持原有的独立逐池配额。
- VM 活跃值槽预算由 `Budget.stack` 承载，计量指令边界上的 `operand_stack.len() + locals.len()`，默认 `run` 使用 1,000,000 个槽位。超限在栈增长或函数调用位置返回 `Resource`，消息为 `stack budget exceeded`。该逻辑计数不限制 Vec 保留容量、Rust 分配器开销、Program 常量、宿主输出缓冲或进程总内存。
- 复合值存放在单次运行创建的 append-only arena 中，以经检查的 `u32` handle 访问。每个对象逻辑计费为 16 字节 header 加每个 `Value` 槽 16 字节；空容器仍计 header。Result 对象固定为 `[Int tag, Value payload]` 两个槽，`0` 表示 `Ok`、`1` 表示 `Err`；Option 对象同样固定为两个槽，`0` 表示 `None`、`1` 表示 `Some`，两者逻辑计费均为 48 字节。构造、深复制和 mutation 都先 preflight/stage，再原子 commit。默认 arena 逻辑上限为 64 MiB，`run_with_limits` 可调整；超限返回 `Resource`。该配额是逻辑估算，不等同于 Rust allocator RSS。
- Ref/WeakRef 存放在独立 RC 堆中，不走 arena。slot 使用 `(generation << 32) | slot` 的 `u64` 句柄，pointee 类型存于 slot；强/弱计数使用单线程 `Cell<usize>`。live slot 逻辑计费 80 字节，dead slot 计费 16 字节，默认 RC 上限为 64 MiB，`run_with_rc_limit` 可独立调整；超限返回 `Resource`。RC 堆配额与 arena、字符串池和 VM 值槽配额分别计量。RC slot 承载 owned 树时，该树的逻辑字节也计入 RC 配额。
- own 值存放在独立 own 堆中，聚合负载不进入 arena。slot 使用 generation-checked `u64` 句柄并记录 `TypeId`；标量/引用叶子计 8 字节，字符串计 16 字节 header 加 UTF-8 字节数，聚合节点计 16 字节 header 加子节点，slot 另计 32 字节 header。默认 own 上限为 64 MiB，`run_with_own_limit` 可独立调整；超限返回 `Resource`。own 配额与 arena、RC、字符串池和 VM 值槽配额分别计量。
- `var` 绑定允许元素/字段 mutation，`let` 绑定禁止。嵌套路径先在 arena 外复制完整根树并更新副本，所有路径、索引、类型和配额检查成功后才提交新对象并原子写回根 local；失败时原 arena 对象、长度、已用字节和根绑定保持不变。
- 短字符串使用 `Value` 槽内 SSO：64 位目标最多内联 7 个 UTF-8 字节，32 位目标最多内联 3 个 UTF-8 字节；内联字符串不消耗动态字符串池配额。更长常量与运行期字符串保存在单次运行的动态字符串池中，按 16 字节 header 加 UTF-8 字节数计费，并使用与 arena 相同的配置上限独立计量。Program 常量池保持不可变；动态字符串不会跨运行保留。
- 递归调用有调用深度上限（当前为 1024 层），超过即执行失败。当前没有 tracing GC；Ref/WeakRef 由显式引用计数释放，arena、动态字符串池、剩余 RC 堆和 own 堆在运行结束时整体释放。共享内存账本只按已计入的受管资源扣减，不扫描对象图、不检测环，也不改变引用计数语义：一个由强 `Ref` 构成的引用环会继续占用账本额度，直到程序用 `WeakRef` 显式打破它。词法作用域退出不会销毁仍被引用的 Ref 或 own 值。
- Rust 宿主 API `runa::host::HostSlab<T>` 提供 safe、generation-checked 的宿主值 slab；`HostHandle<T>` 是类型隔离的不透明句柄，释放、重用或跨类型使用不会产生 UB，失效句柄返回 `HostSlabError::StaleHandle`。该 API 当前不暴露脚本级 FFI 语法。

## 6. 错误与诊断

`compile` 按词法分析、语法分析、语义检查、编译和字节码验证的阶段顺序返回首个阶段错误；每个阶段内部遇到首个错误即停止，不聚合错误，也不跨阶段按源码位置排序。`run` 同样返回首个运行时错误。错误通过 Rust `Result<_, Error>` 传播；语言提供显式 `Result<T, E>` 错误值和 `?` 传播，但不提供脚本级异常捕获、错误捕获栈展开或对运行时故障的自动转换。错误包含 `ErrorKind`、`Span`、起始 `Position` 和消息；消息用于诊断，不承诺稳定机器接口。源码映射错误使用真实半开 Span；没有源码映射的 VM/验证器内部错误以 `Span { start: 0, end: 0 }` 表示 synthetic sentinel，其 Position 仅是占位显示坐标，不代表源码位置。`ErrorKind` 为现有公开分类：

- `Lexical`：非法字符、数字格式或字符串转义；`Syntax`：语法错误；`Name`：名称解析错误，如未定义变量或重复绑定；`Type`：静态类型或绑定可变性错误。
- `Compile`：编译阶段诊断，包括整数字面量超出 `Int` 范围、必然终止语句后的不可达源码，以及函数外 `return`、循环外 `break`/`continue` 等语义结构错误。
- `Runtime`：VM 执行中的算术或操作错误，也用于字节码验证失败和入口 `main` 返回 `Err(E)` 的宿主呈现；验证器错误属于实现内部一致性诊断，不是脚本异常。入口 `Err` 的消息格式为 `Err(payload)`，位置使用 synthetic sentinel。
- `Resource`：指令预算、VM 值槽、调用深度、arena 逻辑字节、RC 堆逻辑字节、own 堆逻辑字节、运行期字符串配额或 `run_with_budget` 的共享内存总额超限，以及无法表示的索引/长度或分配失败；位置取触发限制的指令。
- `HostIo`：仅表示 VM 的 `print` 写入宿主输出流失败，位置取 `print` 语句；CLI 读取源文件失败不是该类别，也不是语言 `Error`。
- `Other`：通用保留类别。

`Span.start..Span.end` 是源码 UTF-8 字节偏移的半开区间；`Position` 行、列均从 1 开始，列按 Unicode 字符计数（不是 UTF-8 字节数）。`Error::at_span` 保留给定源码映射；`Error::at` 生成 `Span { start: 0, end: 0 }` synthetic sentinel，传入的 Position 仅作显示坐标，不代表源码位置。没有源码映射的 VM/验证器内部错误可使用该 sentinel。

CLI 参数错误写到标准错误并以退出码 2 结束；文件读取失败写 `路径: 操作系统错误` 到标准错误并以失败退出。编译/运行 `Error` 写到标准错误，格式为 `路径:行:列: 类别: 消息`，失败退出；成功运行退出码为 0。入口 `main` 返回 `Ok(T)` 时退出码为 0 且不自动打印 `T`；返回 `Err(E)` 时以 `Runtime: Err(...)` 诊断写标准错误并退出 1。CLI 不输出源码片段、caret 或 Span 结束位置。

## 7. CLI 与测试

- `runa run <file.rua>` 编译并执行源码入口；`runa run <file.ruac>` 解码并重新验证字节码后执行。`runa check <file.rua>` 完成模块解析、静态语义检查、字节码编译和验证，但不执行程序且不输出成功文本。`runa compile <input.rua> <output.ruac>` 编译源码及模块依赖并写出字节码，不执行程序。
- `run` 接受 `.rua` 和 `.ruac`；`check` 仅接受 `.rua`；`compile` 要求 `.rua` 输入与 `.ruac` 输出。参数错误（包括用法错误和扩展名不符）写到标准错误并以退出码 2 结束。文件读取/写入失败写路径及操作系统错误并以失败退出，不包装为语言 `Error`。模块编译、字节码解码/验证及运行错误写输入路径、起始行列、`ErrorKind` 调试名称和消息到标准错误，失败退出；成功命令退出码为 0。CLI 不展示 Span 结束位置或源码行。
- Rust 测试通过 `cargo test` 运行，包含语言 API、虚拟机、验证器和 CLI 集成测试；当前没有 `.rua` 语言级测试框架。
- 内存验证使用 nightly Miri 运行库测试；`fuzz/` 提供 libFuzzer 字节码目标，种子覆盖各类合法能力组合和恶意函数计数。`cargo test` 同时保留确定性字节码模糊 smoke；在 Miri 下该 smoke 自动降低迭代次数，使 `cargo miri test` 可以完整执行。

## 8. 字节码格式

`Program::to_bytes()` 和 `Program::from_bytes(bytes)` 使用单一二进制格式，没有版本阶梯。文件以 `RUAC` 魔数、1 字节格式代号（`FORMAT_MAJOR`）和 little-endian `u64` feature mask 开头；后续操作码编号及字段按显式格式编码，不依赖 Rust 类型内存布局。

格式代号标记"机器码布线的换代"——指令布局、段序或字宽的互不兼容变更，此时旧文件无法再被读取。新增能力不是换代，而是置位一个 feature bit：旧文件不改写、新读者若无对应位则拒绝，版本号没有需要提升的东西。目前唯一的能力位是 `NATIVE_CALL`（原生函数经统一的 `NativeCall(fn_id, argc)` 指令调用，而不是每种原生一个指令）。因此"某能力从 V5 才开始有"这类说法在本语言中不存在，能力只由 feature bit 描述。

所有源码能力在同一个格式中共存：类型表、record 布局、函数签名与局部类型元数据、扩展 mutation 路径侧表（每条路径是若干 `u32`：`u32::MAX` 表示数组索引投影，其余值为 record 字段索引，指令通过 `path_id`/`path_len` 引用），Result/Option/Ref/WeakRef 类型标签与操作码，own 元数据尾段，以及函数值、闭包模板种类和 capture 元数据。源码位置的行列被保留，源码 Span 和源码哈希不存储。

`.ruac` 的定位是"已通过验证的字节码"，不是"源码缓存"。因此只保留行列用于把运行时错误指回源码行，不存储源码 Span 与源码哈希：携带哈希会让 `.ruac` 显得可以检测源码是否变化，但那需要比对完整源码、并把字节码文件变成带缓存失效逻辑的构建产物，超出本格式的职责。想校验产物与源码是否一致，由宿主或构建工具在格式之外完成。

编码前与解码后都会调用字节码 verifier。解码拒绝未知魔数、未知格式代号、不支持的 feature bit、未知操作码、截断字段、非法布尔值或 UTF-8、尾随数据，以及超过实现资源上限的文件、条目、字符串和源码位置（行列分量上限为 1,000,000）。解码后必须通过 typed verifier，且类型图无环、深度不超过 256；region budget 摘要须与代码推导一致，或整体为零表示未优化。格式代号不匹配时必须拒绝；当某个 feature bit 是读取该文件所必需的而读者不认识它时，拒绝并指出缺的是哪个能力。CLI 可用 `compile` 生成并用 `run` 加载 `.ruac`，每次加载都会重新验证。

## 9. 当前未实现

以下能力不属于当前可用规范：void 函数、泛型、`map`/`filter` 等回调式集合操作、借用检查、脚本级 FFI、脚本级异常捕获、宏/反射/eval、并发/异步、REPL、包管理、构建系统、linter、调试器、文档生成和源码哈希缓存。模块首版仅支持具名函数静态导入/导出，循环依赖拒绝；默认导出、变量导入/导出、重导出、模块初始化和包解析均未实现。

这些项目只有在实现并加入对应测试后，才可从本节移入规范正文。