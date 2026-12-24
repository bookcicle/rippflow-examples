import { proxyActivities, defineQuery, setHandler } from '@temporalio/workflow';
import type * as activities from './activities';

const { reserveInventory, captureOrderPayment, notifyFulfillment } =
  proxyActivities<typeof activities>({
    startToCloseTimeout: '30s',
    retry: { maximumAttempts: 3 },
  });

export const orderStageQuery = defineQuery<string>('orderStage');

export interface OrderInput {
  orderId: string;
  sku: string;
  quantity: number;
  amountCents: number;
}

export async function processNativeOrderWorkflow(input: OrderInput) {
  let stage = 'reserving_inventory';
  setHandler(orderStageQuery, () => stage);

  const reservation = await reserveInventory(input.orderId, input.sku, input.quantity);
  stage = 'capturing_payment';
  const payment = await captureOrderPayment(input.orderId, input.amountCents);
  stage = 'notifying_fulfillment';
  const shipment = await notifyFulfillment(input.orderId, reservation.reservationId);
  stage = 'completed';

  return {
    orderId: input.orderId,
    reservationId: reservation.reservationId,
    chargeId: payment.chargeId,
    shipmentStatus: shipment.shipmentStatus,
  };
}
