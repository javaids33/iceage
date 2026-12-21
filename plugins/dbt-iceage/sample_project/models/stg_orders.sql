{{
  config(
    materialized='table',
    schema='mart',
    target='mart.stg_orders'
  )
}}

SELECT
  CAST(order_id AS BIGINT) AS order_id,
  CAST(customer_id AS BIGINT) AS customer_id,
  LOWER(TRIM(status)) AS status,
  CAST(amount_usd AS DOUBLE) AS amount_usd,
  CAST(order_ts AS DATE) AS order_date
FROM {{ source('raw', 'orders') }}
WHERE order_id IS NOT NULL
  AND amount_usd >= 0
