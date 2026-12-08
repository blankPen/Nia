# Nia 快速开发入口。核心是 `make dev`：改完代码一键起 app 看效果，
# 产物走每 worktree 独立的 target + 依赖 reflink 播种，只对改动的 Rust 增量重编。
# 细粒度命令直接跑 scripts/dev.sh（见它首行 help）。

.DEFAULT_GOAL := help
.PHONY: help dev engine check test ui zgx-check relay

help: ## 列出可用目标
	@grep -E '^[a-zA-Z_-]+:.*?## ' $(MAKEFILE_LIST) \
	  | awk 'BEGIN {FS = ":.*?## "}; {printf "  \033[36m%-14s\033[0m %s\n", $$1, $$2}'

dev: ## 启动开发版 app（引擎+app 增量重编，引擎真重编就重启它，依赖产物靠 reflink 播种复用）
	./scripts/dev-app.sh

engine: ## 重编引擎（增量）+ symlink（改了 crates/* 或 apps/nia 后跑）
	./scripts/dev-app.sh engine

check: ## 按改动 check 受影响 crate
	./scripts/dev.sh affected

test: ## 跑 nia-engine 的 lib 测试（TEST=<过滤> 可选，如 `make test TEST=repos`）
	./scripts/dev.sh test nia-engine $(if $(TEST),$(TEST),)

ui: ## 跑单个 Luau 用例（UI=<用例名>，必填）
	./scripts/dev.sh ui $(UI)

zgx-check: ## 桌面端 Rust 类型检查
	./scripts/dev.sh zgx-check

relay: ## relay 的 npm test
	./scripts/dev.sh relay