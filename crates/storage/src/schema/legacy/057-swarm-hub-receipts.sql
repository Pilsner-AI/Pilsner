-- Only Hub receipts need these keys. Keep ordinary Swarm audit writes small.
CREATE UNIQUE INDEX swarm_hub_offer_node ON swarm_audit(swarm_id, json_extract(detail_json,'$.nodeId'))
    WHERE action='hub.measurement.offer';
CREATE UNIQUE INDEX swarm_hub_binding_attempt ON swarm_audit(json_extract(detail_json,'$.attemptId'))
    WHERE action='hub.measurement.bind';
CREATE UNIQUE INDEX swarm_hub_binding_receipt ON swarm_audit(json_extract(detail_json,'$.experimentRunId'))
    WHERE action='hub.measurement.bind';
CREATE UNIQUE INDEX swarm_hub_binding_offer ON swarm_audit(json_extract(detail_json,'$.workerId'), json_extract(detail_json,'$.hubRunId'))
    WHERE action='hub.measurement.bind';

UPDATE host SET min_reader=57;
PRAGMA user_version=57;
