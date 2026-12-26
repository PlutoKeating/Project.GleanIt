-- additive：编程工具的匿名评分。一行是一张用过的盲化票据。
-- spent 是票面随机数的 sha256：发票时云端看不见它，所以这一行认不出来自哪个账号，这里也没有任何账号列。
CREATE TABLE IF NOT EXISTS agent_ratings (
  spent TEXT PRIMARY KEY,
  agent TEXT NOT NULL,
  season TEXT NOT NULL,
  score INTEGER NOT NULL CHECK (score BETWEEN 1 AND 5),
  reasons INTEGER NOT NULL CHECK (reasons BETWEEN 0 AND 127)
);
CREATE INDEX IF NOT EXISTS agent_ratings_season ON agent_ratings (season, agent);
