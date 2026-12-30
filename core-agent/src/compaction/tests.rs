// core-agent/src/compaction/tests.rs
//
// 压缩子系统单测。为保持测试模块路径（`compaction::tests::*`）与全部可见性不变，
// 单测内容按 `include!` 拼回同一个模块，只是物理上拆到 tests/ 下的多个文件。

include!("tests/part1.rs");
include!("tests/part2.rs");
include!("tests/part3.rs");
include!("tests/part4.rs");
