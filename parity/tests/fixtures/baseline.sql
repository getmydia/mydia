CREATE TABLE "users" ("id" TEXT PRIMARY KEY);
CREATE UNIQUE INDEX "users_id" ON "users" ("id");
CREATE TABLE "api_keys" ("id" TEXT PRIMARY KEY);
CREATE TABLE "oban_jobs" ("id" INTEGER PRIMARY KEY);
