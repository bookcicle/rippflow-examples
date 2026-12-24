export async function reserveInventory(orderId: string, sku: string, quantity: number) {
  return {
    orderId,
    sku,
    quantity,
    reservationId: `rsv-${orderId}`,
  };
}

export async function captureOrderPayment(orderId: string, amountCents: number) {
  return {
    orderId,
    amountCents,
    chargeId: `chg-${orderId}`,
  };
}

export async function notifyFulfillment(orderId: string, reservationId: string) {
  return {
    orderId,
    reservationId,
    shipmentStatus: 'DISPATCHED',
  };
}
