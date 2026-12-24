import { Client, Connection } from '@temporalio/client';
import { processNativeOrderWorkflow } from './workflows';

async function main() {
  const connection = await Connection.connect({
    address: process.env.TEMPORAL_ADDRESS || '127.0.0.1:7233',
  });
  const client = new Client({
    connection,
    namespace: process.env.TEMPORAL_NAMESPACE || 'default',
  });
  const result = await client.workflow.execute(processNativeOrderWorkflow, {
    taskQueue: process.env.TEMPORAL_TASK_QUEUE || 'native-order-fulfillment-queue',
    workflowId: 'native-order-demo-001',
    args: [{ orderId: 'ORD-9001', sku: 'RF-STDIO', quantity: 2, amountCents: 4900 }],
  });
  console.log(JSON.stringify(result));
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
