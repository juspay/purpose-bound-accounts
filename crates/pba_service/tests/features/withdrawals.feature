Feature: Withdrawals
  Withdrawals can only be made from the self-contribution pool.
  All amounts are in paisa (1 INR = 100 paisa).

  Scenario: Withdraw from self-pool
    Given a "health" account exists for holder "66666666-6666-6666-6666-666666666666" with origin IFSC "HDFC0006666" and account number "6666666666"
    And the account has 5000 in self-pool and 3000 in others-pool
    When I withdraw 2000
    Then the withdrawal should succeed with amount 2000

  Scenario: Withdrawal of exact self-pool balance
    Given a "health" account exists for holder "68686868-6868-6868-6868-686868686868" with origin IFSC "HDFC0068686" and account number "6868686868"
    And the account has 5000 in self-pool and 3000 in others-pool
    When I withdraw 5000
    Then the withdrawal should succeed with amount 5000
    And the self contribution should be 0
    And the others contribution should be 3000

  Scenario: Withdrawal exceeding self-pool is rejected
    Given a "health" account exists for holder "77777777-7777-7777-7777-777777777777" with origin IFSC "HDFC0007777" and account number "7777777777"
    And the account has 1000 in self-pool and 5000 in others-pool
    When I attempt to withdraw 999999
    Then the withdrawal should be rejected as insufficient funds

  Scenario: Withdrawal on a frozen account is rejected
    Given a "health" account exists for holder "78787878-7878-7878-7878-787878787878" with origin IFSC "HDFC0078787" and account number "7878787878"
    And the account has 5000 in self-pool and 0 in others-pool
    And the account is frozen
    When I attempt to withdraw 1000
    Then the withdrawal should be rejected as account not active

  Scenario: Withdrawal on a closed account is rejected
    Given a "health" account exists for holder "79797979-7979-7979-7979-797979797979" with origin IFSC "HDFC0079797" and account number "7979797979"
    And the account is closed
    When I attempt to withdraw 1000
    Then the withdrawal should be rejected as account not active

  Scenario: Withdrawal echoes the supplied gateway_ref
    Given a "health" account exists for holder "7A7A7A7A-7A7A-7A7A-7A7A-7A7A7A7A0099" with origin IFSC "HDFC007A7A9" and account number "707070099"
    And the account has 5000 in self-pool and 0 in others-pool
    When I withdraw 1000 with gateway ref "gw-api-wd-99"
    Then the withdrawal should succeed with amount 1000
    And the withdrawal response should echo gateway ref "gw-api-wd-99"

  # Withdrawals through WithdrawFromPBAccount, which return their id and
  # status and store where the money goes.

  @api
  Scenario: A withdrawal returns its id and status, and is listed with the account's transactions
    Given a "health" account exists for holder "wd-ada-01" with origin IFSC "HDFC0051001" and account number "9051001001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I withdraw 2000 paisa from the PB account
    Then the withdrawal is "settled"
    And the withdrawal has no destination
    And the PB account's transactions include the withdrawal as "settled"
    And the withdrawal's row names its posted TigerBeetle transfer of 2000 paisa from the PB account
    And the withdrawal's row has no correlation_id and no timeout
    And the self contribution should be 3000

  @api
  Scenario: A withdrawal stores and returns a bank account destination
    Given a "health" account exists for holder "wd-fay-01" with origin IFSC "HDFC0051006" and account number "9051006001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I withdraw 1000 paisa from the PB account to IFSC "HDFC0009999" account "XXXXXX1234"
    Then the withdrawal is "settled"
    And the withdrawal's destination is IFSC "HDFC0009999" account "XXXXXX1234"

  @api
  Scenario Outline: A withdrawal with a bad bank account destination is refused: <case>
    Given a "health" account exists for holder "wd-hal-01" with origin IFSC "HDFC0051008" and account number "9051008001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I attempt to withdraw 1000 paisa from the PB account to IFSC "<ifsc>" account "<account>"
    Then the withdrawal fails with "Validation"
    And the error message contains "<field>"
    And the self contribution should be 5000

    Examples:
      | case                         | ifsc        | account                | field                      |
      | a malformed IFSC             | HDFC1234    | XXXXXX1234             | destination_ifsc           |
      | an IFSC with no account      | HDFC0009999 |                        | destination_account_masked |
      | an account number too long   | HDFC0009999 | XXXXXXXXXXXXXXXXX12345 | destination_account_masked |

  @api
  Scenario: A replayed withdrawal returns the same withdrawal
    Given a "health" account exists for holder "wd-lou-01" with origin IFSC "HDFC0051012" and account number "9051012001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I withdraw 1000 paisa from the PB account with idempotency key "wd-key-lou-1"
    And I withdraw 1000 paisa from the PB account with idempotency key "wd-key-lou-1"
    Then the replay returned the same withdrawal
    And the self contribution should be 4000

  @api
  Scenario: A replayed withdrawal returns the first withdrawal after the PB account is frozen
    Given a "health" account exists for holder "wd-zed-01" with origin IFSC "HDFC0051026" and account number "9051026001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I withdraw 1000 paisa from the PB account with idempotency key "wd-key-zed-1"
    And I set the PB account status to "frozen"
    And I withdraw 1000 paisa from the PB account with idempotency key "wd-key-zed-1"
    Then the replay returned the same withdrawal
    And the withdrawal is "settled"
    And the self contribution should be 4000

  @api
  Scenario: A withdrawal with a used idempotency key and a different amount is refused
    Given a "health" account exists for holder "wd-max-01" with origin IFSC "HDFC0051013" and account number "9051013001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I withdraw 1000 paisa from the PB account with idempotency key "wd-key-max-1"
    And I withdraw 2000 paisa from the PB account with idempotency key "wd-key-max-1"
    Then the withdrawal fails with "IdempotencyKeyConflict"
    And the error message contains "amount differs"
    And the self contribution should be 4000

  @api
  Scenario: A withdrawal with a used idempotency key and a different destination is refused
    Given a "health" account exists for holder "wd-ned-01" with origin IFSC "HDFC0051014" and account number "9051014001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I withdraw 1000 paisa from the PB account to IFSC "HDFC0009999" account "XXXXXX1234" with idempotency key "wd-key-ned-1"
    And I withdraw 1000 paisa from the PB account to IFSC "ICIC0009999" account "XXXXXX9876" with idempotency key "wd-key-ned-1"
    Then the withdrawal fails with "IdempotencyKeyConflict"
    And the error message contains "destination_ifsc differs"
    And the self contribution should be 4000

  @api
  Scenario: A withdrawal with an idempotency key a payment used is refused
    Given a "health" account exists for holder "wd-oli-01" with origin IFSC "HDFC0051015" and account number "9051015001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I pay 1000 to merchant "HOSP51" with MCC "8062" described as "keyed payment" with idempotency key "wd-key-oli-1"
    And I withdraw 1000 paisa from the PB account with idempotency key "wd-key-oli-1"
    Then the withdrawal fails with "IdempotencyKeyConflict"
    And the error message contains "operation differs"
    And the self contribution should be 4000

  # The service has 10 database connections; 20 requests queue for them and
  # for the key's unique index. The self pool holds less than two
  # withdrawals, so a request that checks what is available after the first
  # one's transfer landed fails the balance check, looks its key up again
  # and replays too.
  @api
  Scenario: More concurrent same-key withdrawals than database connections make one withdrawal
    Given a "health" account exists for holder "wd-tia-01" with origin IFSC "HDFC0051020" and account number "9051020001"
    And the account has 5000 in self-pool and 0 in others-pool
    When 20 concurrent withdrawals of 3000 paisa from the PB account with idempotency key "wd-key-tia-1" are attempted
    Then all concurrent withdrawals return one withdrawal
    And the self contribution should be 2000
