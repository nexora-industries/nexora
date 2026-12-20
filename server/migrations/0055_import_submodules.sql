-- 导入主仓库时可为一级子模块创建独立仓库和导入任务，子模块导入不继续递归。
ALTER TABLE repository_imports
  ADD COLUMN IF NOT EXISTS submodule_depth int NOT NULL DEFAULT 0 CHECK(submodule_depth >= 0);
