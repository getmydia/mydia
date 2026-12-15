import { useQuery } from "@tanstack/react-query";
import { api } from "../../api/client";

export function HealthPage() {
  const health = useQuery({
    queryKey: ["health"],
    queryFn: async () => {
      const { data, error } = await api.GET("/api/v1/health");
      if (error || !data) throw new Error("health check failed", { cause: error });
      return data;
    },
  });

  if (health.isPending) {
    return <span className="loading loading-spinner" aria-label="Checking server" />;
  }
  if (health.isError) {
    return (
      <div role="alert" className="alert alert-error">
        Server unreachable
      </div>
    );
  }
  return (
    <div role="status" className="alert alert-success">
      Server OK, version {health.data.version}
    </div>
  );
}
