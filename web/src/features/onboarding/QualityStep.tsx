import { useQuery } from "@tanstack/react-query";
import { guideLibraryQuery, guideQuery } from "../quality/guide";
import { QualityGuide } from "../quality/QualityGuide";
import type { StepProps } from "./StepFrame";

/** The quality guide. A library that was there already suggests its answers. */
export function QualityStep({ nav }: StepProps) {
  const status = useQuery(guideQuery);
  const library = useQuery({ ...guideLibraryQuery, retry: false });
  if (!status.data || library.isPending) {
    return (
      <div className="flex justify-center py-20">
        <span className="loading loading-spinner loading-lg text-primary/50" />
      </div>
    );
  }
  return <QualityGuide status={status.data} library={library.data ?? null} nav={nav} skippable />;
}
