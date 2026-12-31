import { HostRouteBootstrapBoundary } from "@/components/host-route-bootstrap-boundary";
import { NeedsYouScreen } from "@/attention/screen";

export default function NeedsYouRoute() {
  return (
    <HostRouteBootstrapBoundary>
      <NeedsYouScreen />
    </HostRouteBootstrapBoundary>
  );
}
