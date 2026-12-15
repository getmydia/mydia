import Config

config :fixture, Oban,
  plugins: [
    {Oban.Plugins.Pruner, max_age: 60},
    {Oban.Plugins.Cron,
     crontab: [
       # every minute
       {"* * * * *", Mydia.Jobs.PluginScheduler},
       {"0 * * * *", Mydia.Jobs.MovieSearch, args: %{"mode" => "all_monitored"}},
       {"30 6,12,18 * * *", Mydia.Jobs.Refresh, args: %{"scope" => "hot", "n" => 3, "all" => true}}
     ]}
  ]
